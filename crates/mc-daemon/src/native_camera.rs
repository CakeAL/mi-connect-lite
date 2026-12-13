//! Same-account distributed camera control, independent of the screen mirror.
use crate::native_send::{ChannelClient, PrimaryClient, negotiate_service_channel};
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_proto::pb::{self, Encoder};
use mc_proto::{channel::ChannelPayload, did::DidShort};
use mc_transport::{endpoint::EndpointError, session::SessionError};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const QUERY: u64 = 3;
const ASSOCIATE: u64 = 5;
const REASSOCIATE: u64 = 11;
const RELEASE: u64 = 7;
const SUCCESS: u64 = 4;
const CAMERA_TYPE: u64 = 2;
const CATEGORY: &str = "CATEG:com.xiaomi.dist.hardware.service:hardware_service:cmd";

fn hardware_packet(did: DidShort, action: u64, info: Option<&[u8]>, seq: u32) -> Vec<u8> {
    let mut request = Encoder::new();
    request
        .varint(1, 1_000_030_001)
        .varint(2, action)
        .varint(
            3,
            if matches!(action, ASSOCIATE | REASSOCIATE) {
                1
            } else {
                u64::MAX
            },
        )
        .varint(4, 14)
        .text(5, "HardwareService");
    if let Some(info) = info {
        request.varint(6, 1).bytes(7, info);
    }
    let mut packet = Encoder::new();
    packet
        .varint(1, 1)
        .text(2, &did.to_text())
        .varint(3, crate::now_millis())
        .text(4, CATEGORY);
    if action == QUERY {
        packet.varint(5, u64::from(seq)).varint(6, 1);
    }
    packet.bytes(8, request.as_slice());
    packet.into_vec()
}

#[derive(Debug, PartialEq)]
enum HardwareReply {
    Camera(Vec<u8>),
    Unconfirmed,
    Completed,
}

fn hardware_reply(data: &[u8], action: u64, seq: u32) -> Result<Option<HardwareReply>> {
    let fields = pb::decode(data)?;
    if pb::text(&fields, 4).as_deref() != Some(CATEGORY) {
        return Ok(None);
    }
    let kind = pb::varint(&fields, 6).unwrap_or_default();
    if action == QUERY {
        if kind != 2 || pb::varint(&fields, 5) != Some(seq.into()) {
            return Ok(None);
        }
        if let Some(code) = pb::varint(&fields, 7)
            && code != 1
        {
            return Err(format!("手机拒绝硬件查询（状态 {code}）").into());
        }
    } else if kind != 0 {
        return Ok(None);
    }
    let Some(body) = pb::bytes(&fields, 8).filter(|b| !b.is_empty()) else {
        return Ok(None);
    };
    let inner = pb::decode(body)?;
    if pb::varint(&inner, 2) != Some(action + 1) {
        return Ok(None);
    }
    if action != QUERY {
        let result = pb::varint(&inner, 8).unwrap_or_default();
        if result != SUCCESS {
            return Err(format!("手机未完成硬件操作 {action}（状态 {result}）").into());
        }
        return Ok(Some(HardwareReply::Completed));
    }
    for field in inner.iter().filter(|f| f.number == 7) {
        if let pb::Field::Bytes(bytes) = &field.value
            && pb::varint(&pb::decode(bytes)?, 4) == Some(CAMERA_TYPE)
        {
            return Ok(Some(HardwareReply::Camera(bytes.clone())));
        }
    }
    Err("手机未提供相机硬件".into())
}

struct Camera {
    inbox: std::collections::VecDeque<Vec<u8>>,
    remote: String,
    primary: PrimaryClient,
    channel: ChannelClient,
    tx: u64,
    id: u32,
    lens: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
#[error("相机服务未确认硬件关联（-20006）。")]
struct NoAssociation;

fn check_camera_result(method: &str, result: &Value) -> Result<()> {
    match result["code"].as_i64() {
        Some(0) => Ok(()),
        Some(-20006) if method == "open" => Err(NoAssociation.into()),
        Some(code) => Err(format!("手机拒绝相机 {method} 请求（{code}）").into()),
        None => Err(format!("相机 {method} 未返回状态码").into()),
    }
}

impl Camera {
    fn connect(
        identity: DidShort,
        name: &str,
        peer: SocketAddr,
        bundle: &IdentityCertBundle,
        service: &str,
    ) -> Result<Self> {
        let started = Instant::now();
        let (primary, channel, hello, tx) = negotiate_service_channel(
            identity,
            name,
            peer,
            service,
            Some(bundle),
            started,
            started + Duration::from_secs(8),
        )?;
        let cam = Self {
            inbox: std::collections::VecDeque::new(),
            remote: hello.device.device_id,
            primary,
            channel,
            tx,
            id: 0,
            lens: None,
        };
        if !hello
            .device
            .account_hash
            .eq_ignore_ascii_case(&bundle.uid_hash_hex)
        {
            return Err("仅允许同账号手机".into());
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(cam)
    }

    fn camera_info(&mut self, did: DidShort) -> Result<Vec<u8>> {
        match self.hardware(did, QUERY, None, None)? {
            HardwareReply::Camera(info) => Ok(info),
            _ => Err("未收到相机硬件参数".into()),
        }
    }

    fn pump(&mut self) -> Result<()> {
        if self.primary.last_ping.elapsed() >= Duration::from_secs(15) {
            self.primary.send_keepalive_ping()?;
        }
        let _ = self.primary.tick()?;
        for raw in self.channel.poll_raw()? {
            if let Some(
                ChannelPayload::Bytes(data) | ChannelPayload::Message { payload: data, .. },
            ) = self.channel.decode_channel_payload(&raw)?
            {
                if self.inbox.len() >= 64 {
                    return Err("相机待处理消息过多".into());
                }
                self.inbox.push_back(data);
            }
        }
        Ok(())
    }

    fn hardware(
        &mut self,
        did: DidShort,
        action: u64,
        info: Option<&[u8]>,
        mut other: Option<&mut Self>,
    ) -> Result<HardwareReply> {
        self.id += 1;
        self.channel
            .send_express(&hardware_packet(did, action, info, self.id))?;
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Some(cam) = other.as_deref_mut() {
                cam.pump()?;
            }
            self.pump()?;
            while let Some(data) = self.inbox.pop_front() {
                if let Some(reply) = hardware_reply(&data, action, self.id)? {
                    return Ok(reply);
                }
            }
        }
        if action != QUERY {
            return Ok(HardwareReply::Unconfirmed);
        }
        Err(format!("手机硬件请求超时（操作 {action}）").into())
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        self.send_rpc(method, params)?;
        self.wait_reply(method, None)
    }

    fn send_rpc(&mut self, method: &str, params: &Value) -> Result<()> {
        self.id += 1;
        let msg = json!({"jsonrpc":"2.0","id":self.id,"method":format!("rpcCamera.{method}"),"params":params});
        self.channel.send_express(&serde_json::to_vec(&msg)?)?;
        Ok(())
    }

    fn wait_reply(&mut self, method: &str, mut hardware: Option<&mut Self>) -> Result<Value> {
        let limit = if method == "open" { 30 } else { 5 };
        let deadline = Instant::now() + Duration::from_secs(limit);
        while Instant::now() < deadline {
            if let Some(hw) = hardware.as_deref_mut() {
                hw.pump()?;
            }
            self.pump()?;
            while let Some(data) = self.inbox.pop_front() {
                let reply: Value = serde_json::from_slice(&data)?;
                if reply["id"] == self.id && reply.get("method").is_none() {
                    if let Some(error) = reply.get("error").filter(|v| !v.is_null()) {
                        return Err(format!("camera {method}: {}", error["code"]).into());
                    }
                    let result = &reply["result"];
                    check_camera_result(method, result)?;
                    return Ok(result.clone());
                }
            }
        }
        Err(format!("手机相机 {method} 请求超时").into())
    }

    fn close(&mut self) -> Result<()> {
        if let Some(lens) = self.lens.take() {
            self.call("close", &json!([1, lens]))?;
        }
        Ok(())
    }

    fn open(&mut self, hw: &str, lens: u32, hardware: &mut Self) -> Result<()> {
        let cb = json!({"packageName":"com.milink.service","name":"cameraCommand","handleName":format!("CameraCallback@{}",crate::now_millis())});
        self.send_rpc("open", &json!([1, lens, hw, 1, cb]))?;
        // The phone can indicate camera use before the RPC result arrives.
        // Track the close obligation even on timeout or rejection.
        self.lens = Some(lens);
        self.wait_reply("open", Some(hardware))?;
        Ok(())
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = self.close();
        let _ = self
            .primary
            .send(&mc_proto::announce::build_disconnect(self.tx));
    }
}

fn lens_list(info: &[u8]) -> Result<Vec<Value>> {
    let obj = pb::decode(info)?;
    let attrs: Value = serde_json::from_slice(pb::bytes(&obj, 6).ok_or("手机未返回相机参数")?)?;
    let cameras = attrs["attr"].as_array().ok_or("手机未返回镜头列表")?;
    let mut lenses = Vec::new();
    for c in cameras {
        let (Some(id), Some(facing)) = (c["cameraId"].as_u64(), c["facing"].as_str()) else {
            continue;
        };
        let preview = &c["character"]["preview"];
        let sizes: Vec<_> = preview["sizes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|size| {
                let w = size["width"].as_u64()?;
                let h = size["height"].as_u64()?;
                (w > 0 && h > 0).then(|| format!("{w}×{h}"))
            })
            .collect();
        let max_fps = preview["fps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|range| range["upper"].as_u64())
            .max();
        lenses.push(json!({"cameraId":id, "facing":facing, "sizes":sizes, "maxFps":max_fps}));
    }
    if lenses.is_empty() {
        return Err("未发现可用镜头".into());
    }
    Ok(lenses)
}

/// Read the phone's distributed camera capabilities without activating any lens.
pub fn capabilities(options: &crate::native_mirror::MirrorOptions) -> Result<Vec<Value>> {
    let bundle = options
        .identity_bundle
        .as_ref()
        .ok_or("请先登录同一小米账号")?;
    let mut hw = Camera::connect(
        options.identity,
        &options.name,
        options.peer,
        bundle,
        "com.milink.service:distributedHardware",
    )?;
    let info = hw.camera_info(options.identity)?;
    lens_list(&info)
}

/// A lens selected by the CLI or by a device-specific camera picker.
pub enum Lens<'a> {
    /// Facing reported by the phone.
    Facing(&'a str),
    /// Numeric camera ID from the latest capability list.
    Id(u32),
}

/// Query camera versions and capabilities or test a lens through the native permission flow.
pub fn probe(
    identity: DidShort,
    name: &str,
    peer: SocketAddr,
    bundle: &IdentityCertBundle,
    hardware: Option<&str>,
    lens: Option<Lens<'_>>,
) -> Result<Value> {
    static TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = if lens.is_some() {
        Some(TEST.try_lock().map_err(|_| "已有镜头正在测试")?)
    } else {
        None
    };
    let mut hw = Camera::connect(
        identity,
        name,
        peer,
        bundle,
        "com.milink.service:distributedHardware",
    )?;
    let info = hw.camera_info(identity)?;
    let lenses = lens_list(&info)?;
    let id = pb::text(&pb::decode(&info)?, 1)
        .filter(|v| !v.is_empty())
        .ok_or("missing camera id")?;
    if hardware.is_some_and(|value| value != id) {
        return Err("camera id does not match phone".into());
    }
    let mut cam = Camera::connect(
        identity,
        name,
        peer,
        bundle,
        "com.milink.service:cameraCommand",
    )?;
    let versions = cam.call("querySupportedVersions", &json!([]))?;
    let mut report = json!({"versions":versions["supportedVersions"],"lenses":lenses});
    if let Some(selected) = lens {
        if !versions["supportedVersions"]
            .as_array()
            .is_some_and(|v| v.contains(&json!(1)))
        {
            return Err("camera protocol v1 unavailable".into());
        }
        let index = lenses
            .iter()
            .find(|c| match selected {
                Lens::Facing(facing) => c["facing"] == facing,
                Lens::Id(id) => c["cameraId"] == id,
            })
            .and_then(|c| c["cameraId"].as_u64())
            .ok_or("unavailable lens")?;
        let index = u32::try_from(index)?;
        // SETDEFAULT is a one-way message. A missing callback is inconclusive;
        // only a successful, authenticated open followed by close passes the test.
        if hw.remote.is_empty() || hw.remote != cam.remote {
            return Err("相机命令与硬件服务的设备标识不一致".into());
        }
        let mut association = HardwareReply::Unconfirmed;
        let opened = (|| -> Result<()> {
            association = hw.hardware(identity, ASSOCIATE, Some(&info), Some(&mut cam))?;
            let first = cam.open(&id, index, &mut hw);
            if !first
                .as_ref()
                .is_err_and(|error| error.is::<NoAssociation>())
            {
                return first;
            }
            // UPDATEDEFAULT is only for a stale association, never for permission errors.
            association = hw.hardware(identity, REASSOCIATE, Some(&info), Some(&mut cam))?;
            if association != HardwareReply::Completed {
                return first;
            }
            cam.open(&id, index, &mut hw)
        })();
        let closed = cam.close();
        drop(cam);
        let released = recover_release(hw.hardware(identity, RELEASE, Some(&info), None), || {
            let mut fresh = Camera::connect(
                identity,
                name,
                peer,
                bundle,
                "com.milink.service:distributedHardware",
            )?;
            if fresh.remote != hw.remote {
                return Err("设备标识已变化，未发送释放请求".into());
            }
            fresh.hardware(identity, RELEASE, Some(&info), None)
        });
        let release_confirmed = finish_test(opened, closed, released)?;
        report["testedCameraId"] = json!(index);
        report["associationConfirmed"] = json!(association == HardwareReply::Completed);
        report["releaseConfirmed"] = json!(release_confirmed);
    }
    Ok(report)
}

// Only reconnect for cleanup when the original transport died. Never replay open.
fn recover_release(
    result: Result<HardwareReply>,
    retry: impl FnOnce() -> Result<HardwareReply>,
) -> Result<HardwareReply> {
    if let Err(error) = &result
        && (error.is::<std::io::Error>()
            || matches!(
                error.downcast_ref::<EndpointError>(),
                Some(EndpointError::Session(SessionError::Unreachable(_)))
            ))
    {
        return retry();
    }
    result
}

fn finish_test(
    opened: Result<()>,
    closed: Result<()>,
    released: Result<HardwareReply>,
) -> Result<bool> {
    let confirmed = matches!(released, Ok(HardwareReply::Completed));
    let mut errors = Vec::new();
    if let Err(error) = opened {
        errors.push(error.to_string());
    }
    if let Err(error) = closed {
        errors.push(format!("关闭未确认（{error}）。"));
    }
    if let Err(error) = released {
        errors.push(format!("硬件释放失败（{error}）。"));
    } else if !errors.is_empty() {
        errors.push(
            if confirmed {
                "手机已确认硬件释放。"
            } else {
                "手机未确认硬件释放。"
            }
            .to_owned(),
        );
    }
    if errors.is_empty() {
        Ok(confirmed)
    } else {
        Err(errors.concat().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_camera_capabilities() {
        let mut info = Encoder::new();
        info.text(1,"private-id").text(6,r#"{"attr":[{"facing":"front","cameraId":7,"character":{"preview":{"sizes":[{"width":1280,"height":720}],"fps":[{"upper":30}]}}}]}"#);
        assert_eq!(
            lens_list(info.as_slice()).unwrap(),
            vec![json!({"cameraId":7,"facing":"front","sizes":["1280×720"],"maxFps":30})]
        );
        assert!(lens_list(&[]).is_err());
    }

    #[test]
    fn only_queries_use_request_envelopes() {
        for action in [QUERY, ASSOCIATE, REASSOCIATE, RELEASE] {
            let bytes = hardware_packet(
                DidShort::from_bytes([1, 2, 3, 4]),
                action,
                (action != QUERY).then_some(b"cam"),
                1,
            );
            let packet = pb::decode(&bytes).unwrap();
            assert_eq!(pb::text(&packet, 2).unwrap(), "01020304");
            assert_eq!(pb::varint(&packet, 6), (action == QUERY).then_some(1));
            assert_eq!(pb::varint(&packet, 5), (action == QUERY).then_some(1));
            let command = pb::decode(pb::bytes(&packet, 8).unwrap()).unwrap();
            assert_eq!(pb::varint(&command, 2), Some(action));
            assert_eq!(pb::bytes(&command, 7).is_some(), action != QUERY);
        }
    }

    #[test]
    fn only_transport_failure_reconnects_for_cleanup() {
        let error = EndpointError::Session(SessionError::Unreachable(17));
        let result = recover_release(Err(error.into()), || Ok(HardwareReply::Completed));
        assert_eq!(result.unwrap(), HardwareReply::Completed);
        assert!(recover_release(Err("denied".into()), || panic!()).is_err());
        assert_eq!(
            recover_release(Ok(HardwareReply::Completed), || panic!()).unwrap(),
            HardwareReply::Completed
        );
    }

    #[test]
    fn reassociation_requires_a_matching_callback() {
        let mut inner = Encoder::new();
        inner.varint(2, 12).varint(8, SUCCESS);
        let mut packet = Encoder::new();
        packet.text(4, CATEGORY).bytes(8, inner.as_slice());
        assert_eq!(
            hardware_reply(packet.as_slice(), REASSOCIATE, 1).unwrap(),
            Some(HardwareReply::Completed)
        );
        assert_eq!(
            hardware_reply(packet.as_slice(), ASSOCIATE, 1).unwrap(),
            None
        );
        assert!(
            check_camera_result("open", &json!({"code":-20006}))
                .unwrap_err()
                .is::<NoAssociation>()
        );
        assert!(
            !check_camera_result("open", &json!({"code":-20001}))
                .unwrap_err()
                .is::<NoAssociation>()
        );
    }

    #[test]
    fn cleanup_status_survives_an_open_error() {
        let opened = check_camera_result("open", &json!({"code": -20006}));
        let error = finish_test(
            opened,
            Err("timeout".into()),
            Ok(HardwareReply::Unconfirmed),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("-20006"));
        assert!(!error.contains("镜头未打开"));
        assert!(error.contains("关闭未确认"));
        assert!(error.contains("未确认硬件释放"));
        assert!(!finish_test(Ok(()), Ok(()), Ok(HardwareReply::Unconfirmed)).unwrap());
        assert!(finish_test(Ok(()), Ok(()), Ok(HardwareReply::Completed)).unwrap());
    }

    #[test]
    fn explicit_rejection_is_terminal() {
        let mut inner = Encoder::new();
        inner.varint(2, ASSOCIATE + 1).varint(8, 8);
        let mut packet = Encoder::new();
        packet.text(4, CATEGORY).bytes(8, inner.as_slice());
        assert!(hardware_reply(packet.as_slice(), ASSOCIATE, 1).is_err());
    }

    #[test]
    fn delivery_is_not_association_or_lens_access() {
        let mut packet = Encoder::new();
        packet
            .text(4, CATEGORY)
            .varint(5, 2)
            .varint(6, 2)
            .varint(7, 1);
        let reply = |action, seq| hardware_reply(packet.as_slice(), action, seq).unwrap();
        assert_eq!(reply(ASSOCIATE, 1), None);
        assert_eq!(reply(QUERY, 2), None);
        assert_eq!(reply(ASSOCIATE, 2), None);
        let mut packet = Encoder::new();
        packet.text(4, CATEGORY).varint(5, 9);
        let mut inner = Encoder::new();
        inner.varint(2, ASSOCIATE + 1).varint(8, SUCCESS);
        packet.bytes(8, inner.as_slice());
        assert_eq!(
            hardware_reply(packet.as_slice(), ASSOCIATE, 2).unwrap(),
            Some(HardwareReply::Completed)
        );
        assert_eq!(hardware_reply(packet.as_slice(), RELEASE, 2).unwrap(), None);
        assert!(
            check_camera_result("open", &json!({"code":-20006}))
                .unwrap_err()
                .to_string()
                .contains("-20006")
        );
        assert!(check_camera_result("open", &json!({})).is_err());
        check_camera_result("open", &json!({"code":0})).unwrap();
    }
}

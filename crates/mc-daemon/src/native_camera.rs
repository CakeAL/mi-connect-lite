//! Same-account distributed camera control, independent of the screen mirror.
use crate::native_send::{ChannelClient, PrimaryClient, negotiate_service_channel};
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_proto::pb::{self, Encoder};
use mc_proto::{channel::ChannelPayload, did::DidShort};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const QUERY: u64 = 3;
const ASSOCIATE: u64 = 5;
const RELEASE: u64 = 7;
const SUCCESS: u64 = 4;
const CAMERA_TYPE: u64 = 2;
const CATEGORY: &str = "CATEG:com.xiaomi.dist.hardware.service:hardware_service:cmd";

fn hardware_packet(did: DidShort, action: u64, info: Option<&[u8]>, seq: u32) -> Vec<u8> {
    let mut request = Encoder::new();
    request
        .varint(1, 1_000_030_001)
        .varint(2, action)
        .varint(3, if action == ASSOCIATE { 1 } else { u64::MAX })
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

struct Camera {
    primary: PrimaryClient,
    channel: ChannelClient,
    tx: u64,
    id: u32,
    lens: Option<u32>,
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

    fn hardware(&mut self, did: DidShort, action: u64, info: Option<&[u8]>) -> Result<Vec<u8>> {
        self.id += 1;
        self.channel
            .send_express(&hardware_packet(did, action, info, self.id))?;
        let deadline =
            Instant::now() + Duration::from_secs(if action == ASSOCIATE { 30 } else { 6 });
        while Instant::now() < deadline {
            let _ = self.primary.tick()?;
            for raw in self.channel.poll_raw()? {
                if let Some(
                    ChannelPayload::Bytes(data) | ChannelPayload::Message { payload: data, .. },
                ) = self.channel.decode_channel_payload(&raw)?
                {
                    let fields = pb::decode(&data)?;
                    if pb::text(&fields, 4).as_deref() != Some(CATEGORY) {
                        continue;
                    }
                    if action == QUERY
                        && (pb::varint(&fields, 6) != Some(2)
                            || pb::varint(&fields, 5).unwrap_or_default() != u64::from(self.id))
                    {
                        continue;
                    }
                    let inner = pb::decode(pb::bytes(&fields, 8).ok_or("no hardware response")?)?;
                    let result = pb::varint(&inner, 8);
                    if pb::varint(&inner, 2) != Some(action + 1) {
                        continue;
                    }
                    if action != QUERY {
                        if result != Some(SUCCESS) {
                            return Err(format!("camera association status {result:?}").into());
                        }
                        return Ok(Vec::new());
                    }
                    for field in inner.iter().filter(|f| f.number == 7) {
                        if let pb::Field::Bytes(bytes) = &field.value {
                            let obj = pb::decode(bytes)?;
                            if pb::varint(&obj, 4) == Some(CAMERA_TYPE) {
                                return Ok(bytes.clone());
                            }
                        }
                    }
                    return Err("phone camera unavailable".into());
                }
            }
        }
        Err(format!("camera hardware action {action} timeout").into())
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        self.id += 1;
        let msg = json!({"jsonrpc":"2.0","id":self.id,"method":format!("rpcCamera.{method}"),"params":params});
        self.channel.send_express(&serde_json::to_vec(&msg)?)?;
        let limit = if method == "open" { 30 } else { 5 };
        let deadline = Instant::now() + Duration::from_secs(limit);
        while Instant::now() < deadline {
            let _ = self.primary.tick()?;
            for raw in self.channel.poll_raw()? {
                if let Some(
                    ChannelPayload::Bytes(data) | ChannelPayload::Message { payload: data, .. },
                ) = self.channel.decode_channel_payload(&raw)?
                {
                    let reply: Value = serde_json::from_slice(&data)?;
                    if reply["id"] == self.id && reply.get("method").is_none() {
                        if let Some(error) = reply.get("error") {
                            return Err(format!("camera {method}: {}", error["code"]).into());
                        }
                        let result = &reply["result"];
                        if result["code"] != 0 {
                            return Err(format!(
                                "camera {method} rejected: {} {}",
                                result["code"], result["message"]
                            )
                            .into());
                        }
                        return Ok(result.clone());
                    }
                }
            }
        }
        Err(format!("camera {method}: timeout").into())
    }

    fn open(&mut self, hw: &str, lens: u32) -> Result<()> {
        let cb = json!({"packageName":"com.milink.service","name":"cameraCommand","handleName":format!("CameraCallback@{}",crate::now_millis())});
        self.call("open", &json!([1, lens, hw, 1, cb]))?;
        self.lens = Some(lens);
        Ok(())
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if let Some(lens) = self.lens.take() {
            let _ = self.call("close", &json!([1, lens]));
        }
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
    let info = hw.hardware(options.identity, QUERY, None)?;
    lens_list(&info)
}

/// Query camera versions and capabilities or test a lens through the native permission flow.
pub fn probe(
    identity: DidShort,
    name: &str,
    peer: SocketAddr,
    bundle: &IdentityCertBundle,
    hardware: Option<&str>,
    lens: Option<&str>,
) -> Result<Value> {
    let mut hw = Camera::connect(
        identity,
        name,
        peer,
        bundle,
        "com.milink.service:distributedHardware",
    )?;
    let info = hw.hardware(identity, QUERY, None)?;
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
    let report = json!({"versions":versions["supportedVersions"],"lenses":lenses});
    if let Some(facing) = lens {
        if !versions["supportedVersions"]
            .as_array()
            .is_some_and(|v| v.contains(&json!(1)))
        {
            return Err("camera protocol v1 unavailable".into());
        }
        let index = lenses
            .iter()
            .find(|c| c["facing"] == facing)
            .and_then(|c| c["cameraId"].as_u64())
            .ok_or("unavailable lens")?;
        let index = u32::try_from(index)?;
        hw.hardware(identity, ASSOCIATE, Some(&info))?;
        let opened = cam.open(&id, index);
        drop(cam);
        let released = hw.hardware(identity, RELEASE, Some(&info));
        opened?;
        released?;
    }
    Ok(report)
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
        for action in [QUERY, ASSOCIATE, RELEASE] {
            let bytes = hardware_packet(
                DidShort::from_bytes([1, 2, 3, 4]),
                action,
                (action != QUERY).then_some(b"cam"),
                1,
            );
            let packet = pb::decode(&bytes).unwrap();
            assert_eq!(pb::text(&packet, 2).unwrap(), "01020304");
            assert_eq!(pb::varint(&packet, 6), (action == QUERY).then_some(1));
            let command = pb::decode(pb::bytes(&packet, 8).unwrap()).unwrap();
            assert_eq!(pb::varint(&command, 2), Some(action));
            assert_eq!(pb::bytes(&command, 7).is_some(), action != QUERY);
        }
    }
}

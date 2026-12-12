//! Same-account distributed camera control, independent of the screen mirror.
use crate::native_send::{ChannelClient, PrimaryClient, negotiate_service_channel};
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_proto::{channel::ChannelPayload, did::DidShort};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
    ) -> Result<Self> {
        let started = Instant::now();
        let (primary, channel, hello, tx) = negotiate_service_channel(
            identity,
            name,
            peer,
            "com.milink.service:cameraCommand",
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
                    eprintln!(
                        "camera callback: method={} id={}",
                        reply["method"], reply["id"]
                    );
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

/// Query camera service versions and optionally test an explicitly selected lens.
pub fn probe(
    identity: DidShort,
    name: &str,
    peer: SocketAddr,
    bundle: &IdentityCertBundle,
    hardware: Option<&str>,
    lens: Option<&str>,
) -> Result<Value> {
    let mut cam = Camera::connect(identity, name, peer, bundle)?;
    let versions = cam.call("querySupportedVersions", &json!([]))?;
    if let Some(lens) = lens {
        if !versions["supportedVersions"]
            .as_array()
            .is_some_and(|list| list.contains(&json!(1)))
        {
            return Err("camera protocol v1 unavailable".into());
        }
        let id = match lens {
            "front" => 1,
            "back" => 0,
            _ => return Err("expected front or back".into()),
        };
        cam.open(hardware.ok_or("missing camera hardware ID")?, id)?;
    }
    Ok(versions["supportedVersions"].clone())
}

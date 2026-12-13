//! Cross-platform `HyperOS` cross-device notification sync (`notifi_trans`).
//!
//! `com.milink.service` (`com.xiaomi.dist.notification`) transports lock-screen
//! phone notifications over the same-account `00150323` `MessageCenter` mesh
//! using dynamic topic `"notifi_trans"` and UTF-8 JSON [`MessageEntity`] frames.
//!
//! Wire flow verified against `HyperOS` `com.milink.service` (v18.2.4):
//!
//! 1. Local device advertises `com.milink.service:NotificationTrans` in its
//!    `00150323` `TrustedDeviceInfo` with `device_type = 2` (`TYPE_PAD`) so the
//!    phone's `NearbyDeviceHelper.isNearbyWlanSupported` selects local LAN
//!    delivery (`transNotificationToNearby`) instead of cloud `MiPush`.
//! 2. After `00150323` `MeshSynced`, the client publishes a `sub` request on
//!    topic `"notifi_trans"` (`base = [0x00]`, `extend = JSON`):
//!    `{"className":"noti_trans","methodName":"sub","data":{"app_list":[{"packageName":"..."}]}}`.
//! 3. On first subscription, the phone pops up a native confirmation dialog and
//!    returns `sub_callback` with `code = -2` (`NO_PERMISSION`). Once the user
//!    approves, a subsequent `sub` returns `code = 1` (`SUCCESS`).
//! 4. Whenever the phone is locked or screen-off (`isKeyguardLocked() || !isInteractive()`),
//!    notifications from subscribed apps arrive on topic `"notifi_trans"` with
//!    `className = "noti_post"`, `methodName = "trans"`, `data.message = NotificationMessage`.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Lyra `MessageCenter` dynamic topic name used by `com.xiaomi.dist.notification`.
pub const TOPIC_NOTIFI_TRANS: &str = "notifi_trans";

/// `ServiceInfoFrame` app name for `NotificationTrans`.
pub const SERVICE_APP_NOTIFICATION_TRANS: &str = "com.milink.service";

/// `ServiceInfoFrame` service name for `NotificationTrans`.
pub const SERVICE_NAME_NOTIFICATION_TRANS: &str = "NotificationTrans";

/// `ServiceData` bytes advertising a pad-compatible notification receiver with
/// switch enabled (`version = 1`, TLV `tag = 3, len = 1, value = 1`).
pub const SERVICE_DATA_NOTIFICATION_TRANS: [u8; 4] = [0x01, 0x03, 0x01, 0x01];

/// `MessageEntity.className` for client -> phone subscription / action requests.
pub const CLASS_NOTI_TRANS: &str = "noti_trans";
/// `MessageEntity.className` for phone -> client notification delivery.
pub const CLASS_NOTI_POST: &str = "noti_post";
/// `MessageEntity.className` for `sub` responses.
pub const CLASS_SUB_CALLBACK: &str = "sub_callback";
/// `MessageEntity.className` for `un_sub` responses.
pub const CLASS_UN_SUB_CALLBACK: &str = "un_sub_callback";
/// `MessageEntity.className` for `query` responses.
pub const CLASS_QUERY_CALLBACK: &str = "query_callback";

/// `NotificationTransServiceImpl` result code: success.
pub const CODE_SUCCESS: i32 = 1;
/// `NotificationTransServiceImpl` result code: failure.
pub const CODE_FAIL: i32 = 0;
/// `NotificationTransServiceImpl` result code: device or connectivity switch is off.
pub const CODE_SWITCH_OFF: i32 = -1;
/// `NotificationTransServiceImpl` result code: waiting for user approval on the phone.
pub const CODE_NO_PERMISSION: i32 = -2;
/// `NotificationTransServiceImpl` result code: encryption key not enabled (cloud path).
pub const CODE_NO_ENCRYPTION_KEY: i32 = -3;

/// Per-app subscription result code: subscribed successfully.
pub const APP_RESULT_SUCCESS: i32 = 1;
/// Per-app subscription result code: app is not installed on the phone.
pub const APP_RESULT_UNINSTALLED: i32 = -20001;

/// Default Android packages subscribed when no custom list is configured.
///
/// The phone's `SubscriptionManager` silently skips uninstalled packages
/// (`resultCode = -20001`) and subscribes to every installed package in this
/// list. Users can also toggle individual apps in the phone's native
/// 「跨设备通知」 settings once the device is subscribed.
pub const DEFAULT_SUBSCRIBED_PACKAGES: &[&str] = &[
    // Xiaomi AppPkgId core communication apps
    "com.android.mms",
    "com.tencent.mm",
    "com.tencent.mobileqq",
    "com.ss.android.lark",
    "com.alibaba.android.rimet",
    "com.tencent.wework",
    // Common messaging, email, social & work apps
    "org.telegram.messenger",
    "org.telegram.messenger.web",
    "com.whatsapp",
    "com.discord",
    "com.Slack",
    "com.xingin.xhs",
    "com.sina.weibo",
    "com.ss.android.ugc.aweme",
    "tv.danmaku.bili",
    "com.zhihu.android",
    "com.eg.android.AlipayGphone",
    "com.taobao.taobao",
    "com.jingdong.app.mall",
    "com.sankuai.meituan",
    "me.ele",
    "com.android.email",
    "com.tencent.androidqqmail",
    "com.netease.mail",
    "com.google.android.gm",
    "com.microsoft.office.outlook",
    "com.twitter.android",
    "com.instagram.android",
    "jp.naver.line.android",
    "com.miui.notes",
    "com.android.calendar",
];

/// Returns the default list of Android package names to subscribe to.
#[must_use]
pub fn default_subscribed_packages() -> Vec<String> {
    DEFAULT_SUBSCRIBED_PACKAGES
        .iter()
        .map(|pkg| (*pkg).to_owned())
        .collect()
}

/// Maps a known Android package name to a concise human-readable app name.
#[must_use]
pub fn display_name_for_package(package: &str) -> Option<&'static str> {
    match package {
        "com.android.incallui" => Some("电话"),
        "com.android.mms" => Some("短信"),
        "com.tencent.mm" => Some("微信"),
        "com.tencent.mobileqq" => Some("QQ"),
        "com.ss.android.lark" => Some("飞书"),
        "com.alibaba.android.rimet" => Some("钉钉"),
        "com.tencent.wework" => Some("企业微信"),
        "org.telegram.messenger" | "org.telegram.messenger.web" => Some("Telegram"),
        "com.whatsapp" => Some("WhatsApp"),
        "com.discord" => Some("Discord"),
        "com.Slack" => Some("Slack"),
        "com.xingin.xhs" => Some("小红书"),
        "com.sina.weibo" => Some("微博"),
        "com.ss.android.ugc.aweme" => Some("抖音"),
        "tv.danmaku.bili" => Some("哔哩哔哩"),
        "com.zhihu.android" => Some("知乎"),
        "com.eg.android.AlipayGphone" => Some("支付宝"),
        "com.taobao.taobao" => Some("淘宝"),
        "com.jingdong.app.mall" => Some("京东"),
        "com.sankuai.meituan" => Some("美团"),
        "me.ele" => Some("饿了么"),
        "com.android.email" => Some("电子邮件"),
        "com.tencent.androidqqmail" => Some("QQ邮箱"),
        "com.netease.mail" => Some("网易邮箱"),
        "com.google.android.gm" => Some("Gmail"),
        "com.microsoft.office.outlook" => Some("Outlook"),
        "com.twitter.android" => Some("X"),
        "com.instagram.android" => Some("Instagram"),
        "jp.naver.line.android" => Some("LINE"),
        "com.miui.notes" => Some("笔记"),
        "com.android.calendar" => Some("日历"),
        _ => None,
    }
}

/// A synced phone notification delivered over `notifi_trans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneNotification {
    /// Monotonic sequence assigned by the phone's `MessageNumberImpl`.
    #[serde(rename = "messageNumber", default)]
    pub message_number: i32,
    /// Phone's Lyra short device ID.
    #[serde(rename = "senderDeviceId", default)]
    pub sender_device_id: String,
    /// Target (local Mac/PC) Lyra short device ID.
    #[serde(rename = "targetDeviceId", default)]
    pub target_device_id: String,
    /// Source Android package name (e.g. `"com.tencent.mm"`).
    #[serde(rename = "packageName", default)]
    pub package_name: String,
    /// Android `StatusBarNotification.getId()`.
    #[serde(rename = "notificationId", default)]
    pub notification_id: i32,
    /// Phone display / market name (e.g. `"Xiaomi 16"`).
    #[serde(rename = "deviceName", default)]
    pub device_name: String,
    /// Android `StatusBarNotification.getKey()`.
    #[serde(rename = "notificationKey", default)]
    pub notification_key: String,
    /// Optional Android notification category (e.g. `"msg"`, `"call"`).
    #[serde(default)]
    pub category: Option<String>,
    /// Notification title (`android.title`).
    #[serde(default)]
    pub title: String,
    /// Notification body text (`android.text`).
    #[serde(default)]
    pub content: String,
    /// Notification post timestamp in milliseconds since Unix epoch.
    #[serde(default)]
    pub timestamp: i64,
    /// Optional extracted SMS verification code.
    #[serde(rename = "verifyCode", default)]
    pub verify_code: Option<String>,
    /// Optional `HyperOS` focus notification JSON parameter.
    #[serde(rename = "focusParam", default)]
    pub focus_param: Option<String>,
}

impl PhoneNotification {
    /// Returns a human-readable app label for display and window titles.
    #[must_use]
    pub fn app_display_name(&self) -> String {
        display_name_for_package(&self.package_name).map_or_else(
            || {
                self.package_name
                    .rsplit('.')
                    .next()
                    .filter(|seg| !seg.is_empty())
                    .unwrap_or(&self.package_name)
                    .to_owned()
            },
            str::to_owned,
        )
    }

    /// Whether the notification carries enough user-visible text to present.
    #[must_use]
    pub fn is_displayable(&self) -> bool {
        !self.package_name.trim().is_empty()
            && (!self.title.trim().is_empty() || !self.content.trim().is_empty())
    }
}

/// One per-package result returned inside `sub_callback` / `un_sub_callback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSubscriptionResult {
    /// Android package name.
    pub package_name: String,
    /// Result code (`1 = success`, `-20001 = uninstalled`, `0 = fail`).
    pub result_code: i32,
    /// Optional human-readable reason from the phone.
    pub reason: String,
}

/// Decoded inbound `notifi_trans` message from the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundNotifTrans {
    /// Phone pushed a lock-screen notification (`className = "noti_post"`, `methodName = "trans"`).
    Notification(Box<PhoneNotification>),
    /// Response to a `sub` request (`className = "sub_callback"`).
    SubscribeCallback {
        /// Overall result code (`CODE_*`).
        code: i32,
        /// Per-package outcomes.
        results: Vec<AppSubscriptionResult>,
    },
    /// Response to an `un_sub` request (`className = "un_sub_callback"`).
    UnsubscribeCallback {
        /// Overall result code (`CODE_*`).
        code: i32,
        /// Per-package outcomes.
        results: Vec<AppSubscriptionResult>,
    },
    /// Response to a `query` request (`className = "query_callback"`).
    QueryCallback {
        /// Overall result code (`CODE_*`).
        code: i32,
        /// Subscribed Android package names reported by the phone.
        packages: Vec<String>,
    },
    /// Unrecognized `className` / `methodName`.
    Unknown {
        /// Raw `className`.
        class_name: String,
        /// Raw `methodName`.
        method_name: String,
    },
}

/// Raw JSON wire envelope matching `com.xiaomi.dist.notification.trans.server.MessageEntity`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MessageEntity {
    #[serde(rename = "className")]
    class_name: String,
    #[serde(rename = "methodName")]
    method_name: String,
    #[serde(default)]
    data: Map<String, Value>,
}

/// Encodes a `sub` request (`className = "noti_trans"`, `methodName = "sub"`).
#[must_use]
pub fn encode_subscribe_request(packages: &[String]) -> Vec<u8> {
    encode_app_list_request("sub", packages)
}

/// Encodes an `un_sub` request (`className = "noti_trans"`, `methodName = "un_sub"`).
#[must_use]
pub fn encode_unsubscribe_request(packages: &[String]) -> Vec<u8> {
    encode_app_list_request("un_sub", packages)
}

/// Encodes a `query` request (`className = "noti_trans"`, `methodName = "query"`).
#[must_use]
pub fn encode_query_request() -> Vec<u8> {
    let entity = MessageEntity {
        class_name: CLASS_NOTI_TRANS.to_owned(),
        method_name: "query".to_owned(),
        data: Map::new(),
    };
    serde_json::to_vec(&entity).unwrap_or_default()
}

/// Encodes a `handle` request (`className = "noti_trans"`, `methodName = "handle"`)
/// asking the phone to open the notification's `PendingIntent`.
#[must_use]
pub fn encode_handle_request(msg: &PhoneNotification) -> Vec<u8> {
    let mut data = Map::new();
    if let Ok(val) = serde_json::to_value(msg) {
        data.insert("message".to_owned(), val);
    }
    let entity = MessageEntity {
        class_name: CLASS_NOTI_TRANS.to_owned(),
        method_name: "handle".to_owned(),
        data,
    };
    serde_json::to_vec(&entity).unwrap_or_default()
}

/// Encodes a `noti_post` / `trans` notification push (used in tests and loopback mocks).
#[must_use]
pub fn encode_notification_post(msg: &PhoneNotification) -> Vec<u8> {
    let mut data = Map::new();
    if let Ok(val) = serde_json::to_value(msg) {
        data.insert("message".to_owned(), val);
    }
    let entity = MessageEntity {
        class_name: CLASS_NOTI_POST.to_owned(),
        method_name: "trans".to_owned(),
        data,
    };
    serde_json::to_vec(&entity).unwrap_or_default()
}

fn encode_app_list_request(method: &str, packages: &[String]) -> Vec<u8> {
    let app_list: Vec<Value> = packages
        .iter()
        .filter(|pkg| !pkg.trim().is_empty())
        .map(|pkg| serde_json::json!({ "packageName": pkg.trim() }))
        .collect();
    let mut data = Map::new();
    data.insert("app_list".to_owned(), Value::Array(app_list));
    let entity = MessageEntity {
        class_name: CLASS_NOTI_TRANS.to_owned(),
        method_name: method.to_owned(),
        data,
    };
    serde_json::to_vec(&entity).unwrap_or_default()
}

fn extract_i32(map: &Map<String, Value>, key: &str, default: i32) -> i32 {
    map.get(key)
        .and_then(|v| {
            v.as_i64().and_then(|n| i32::try_from(n).ok()).or_else(|| {
                #[allow(clippy::cast_possible_truncation)]
                v.as_f64().map(|f| f as i32)
            })
        })
        .unwrap_or(default)
}

fn parse_subscription_results(data: &Map<String, Value>) -> Vec<AppSubscriptionResult> {
    let Some(items) = data.get("result").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let package_name = obj
            .get("appInfo")
            .and_then(Value::as_object)
            .and_then(|a| a.get("packageName"))
            .and_then(Value::as_str)
            .or_else(|| obj.get("packageName").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned();
        if package_name.is_empty() {
            continue;
        }
        let result_code = extract_i32(obj, "resultCode", CODE_FAIL);
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        out.push(AppSubscriptionResult {
            package_name,
            result_code,
            reason,
        });
    }
    out
}

/// Decodes a UTF-8 JSON `MessageEntity` received on topic `"notifi_trans"`.
pub fn decode_inbound(extend_bytes: &[u8]) -> Result<InboundNotifTrans, serde_json::Error> {
    let entity: MessageEntity = serde_json::from_slice(extend_bytes)?;
    match entity.class_name.as_str() {
        CLASS_NOTI_POST if entity.method_name == "trans" => {
            let msg_val = entity
                .data
                .get("message")
                .cloned()
                .unwrap_or(Value::Object(Map::new()));
            let msg: PhoneNotification = serde_json::from_value(msg_val)?;
            Ok(InboundNotifTrans::Notification(Box::new(msg)))
        }
        CLASS_SUB_CALLBACK => Ok(InboundNotifTrans::SubscribeCallback {
            code: extract_i32(&entity.data, "code", CODE_FAIL),
            results: parse_subscription_results(&entity.data),
        }),
        CLASS_UN_SUB_CALLBACK => Ok(InboundNotifTrans::UnsubscribeCallback {
            code: extract_i32(&entity.data, "code", CODE_FAIL),
            results: parse_subscription_results(&entity.data),
        }),
        CLASS_QUERY_CALLBACK => {
            let code = extract_i32(&entity.data, "code", CODE_FAIL);
            let packages = entity
                .data
                .get("result")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| {
                            v.as_object()
                                .and_then(|o| o.get("packageName"))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(InboundNotifTrans::QueryCallback { code, packages })
        }
        _ => Ok(InboundNotifTrans::Unknown {
            class_name: entity.class_name,
            method_name: entity.method_name,
        }),
    }
}

/// Cross-platform lifecycle state of notification sync with the active peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NotificationSyncState {
    /// Feature turned off by the user.
    Disabled,
    /// Waiting for a same-account `00150323` mesh session to synchronize.
    WaitingMesh,
    /// Subscription request has been sent; waiting for phone reply.
    Subscribing,
    /// Phone prompted the user for notification-sync permission (`code = -2`).
    AwaitingPhonePermission,
    /// Phone's interconnectivity or per-device notification switch is off (`code = -1`).
    SwitchOff,
    /// Actively subscribed and receiving lock-screen notifications.
    Active {
        /// Number of installed phone apps currently subscribed.
        subscribed_count: usize,
    },
    /// Subscription failed with a descriptive message.
    Error {
        /// Human-readable error message.
        message: String,
    },
}

impl NotificationSyncState {
    /// Applies a `sub_callback` response to compute the next state.
    #[must_use]
    pub fn on_subscribe_callback(code: i32, results: &[AppSubscriptionResult]) -> Self {
        match code {
            CODE_SUCCESS => {
                let subscribed_count = results
                    .iter()
                    .filter(|r| r.result_code == APP_RESULT_SUCCESS)
                    .count();
                Self::Active { subscribed_count }
            }
            CODE_NO_PERMISSION => Self::AwaitingPhonePermission,
            CODE_SWITCH_OFF => Self::SwitchOff,
            other => Self::Error {
                message: format!("手机拒绝了通知订阅 (code {other})"),
            },
        }
    }
}

/// Bounded deduplicator preventing identical notifications from popping twice
/// when the phone retries or updates metadata without changing text.
#[derive(Debug, Default)]
pub struct NotificationDeduplicator {
    recent: VecDeque<(String, u64)>,
}

impl NotificationDeduplicator {
    const MAX_ENTRIES: usize = 64;
    const WINDOW_MS: u64 = 10_000;

    /// Returns `true` if `notif` should be presented (not a recent duplicate),
    /// recording its fingerprint at `now_ms`.
    pub fn accept(&mut self, notif: &PhoneNotification, now_ms: u64) -> bool {
        if !notif.is_displayable() {
            return false;
        }
        while let Some((_, ts)) = self.recent.front() {
            if now_ms.saturating_sub(*ts) > Self::WINDOW_MS {
                self.recent.pop_front();
            } else {
                break;
            }
        }
        let key = format!(
            "{}|{}|{}|{}|{}",
            notif.sender_device_id,
            notif.package_name,
            notif.notification_key,
            notif.title,
            notif.content
        );
        if self.recent.iter().any(|(seen, _)| seen == &key) {
            return false;
        }
        if self.recent.len() >= Self::MAX_ENTRIES {
            self.recent.pop_front();
        }
        self.recent.push_back((key, now_ms));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_request_matches_milink_message_entity_schema() {
        let pkgs = vec!["com.tencent.mm".to_owned(), "com.android.mms".to_owned()];
        let bytes = encode_subscribe_request(&pkgs);
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["className"], "noti_trans");
        assert_eq!(parsed["methodName"], "sub");
        assert_eq!(
            parsed["data"]["app_list"][0]["packageName"],
            "com.tencent.mm"
        );
        assert_eq!(
            parsed["data"]["app_list"][1]["packageName"],
            "com.android.mms"
        );
    }

    #[test]
    fn decodes_notification_post_and_app_display_name() {
        let json = br#"{
            "className": "noti_post",
            "methodName": "trans",
            "data": {
                "message": {
                    "messageNumber": 42,
                    "senderDeviceId": "9160C327",
                    "targetDeviceId": "275DF45D",
                    "packageName": "com.tencent.mm",
                    "notificationId": 100,
                    "deviceName": "Xiaomi 16",
                    "notificationKey": "0|com.tencent.mm|100|null|10200",
                    "category": "msg",
                    "title": "Alice",
                    "content": "Hello from lockscreen",
                    "timestamp": 1797152165181
                }
            }
        }"#;
        let decoded = decode_inbound(json).unwrap();
        let InboundNotifTrans::Notification(msg) = decoded else {
            panic!("expected Notification, got {decoded:?}");
        };
        assert_eq!(msg.message_number, 42);
        assert_eq!(msg.package_name, "com.tencent.mm");
        assert_eq!(msg.app_display_name(), "微信");
        assert_eq!(msg.title, "Alice");
        assert_eq!(msg.content, "Hello from lockscreen");
        assert!(msg.is_displayable());
    }

    #[test]
    fn decodes_subscribe_callback_with_gson_double_code() {
        // Gson serializes boxed Integers inside Map<String, Object> as numbers
        // (often floats like 1.0 or -2.0 on round-trip).
        let json = br#"{
            "className": "sub_callback",
            "methodName": "sub_callback",
            "data": {
                "code": 1.0,
                "result": [
                    {"appInfo": {"packageName": "com.tencent.mm"}, "resultCode": 1.0, "reason": ""},
                    {"appInfo": {"packageName": "com.example.missing"}, "resultCode": -20001.0, "reason": "Application has been uninstalled"}
                ]
            }
        }"#;
        let decoded = decode_inbound(json).unwrap();
        let InboundNotifTrans::SubscribeCallback { code, results } = decoded else {
            panic!("expected SubscribeCallback");
        };
        assert_eq!(code, CODE_SUCCESS);
        assert_eq!(results.len(), 2);
        assert_eq!(
            NotificationSyncState::on_subscribe_callback(code, &results),
            NotificationSyncState::Active {
                subscribed_count: 1
            }
        );
    }

    #[test]
    fn deduplicator_drops_repeats_within_window_and_allows_after() {
        let mut dedup = NotificationDeduplicator::default();
        let notif = PhoneNotification {
            message_number: 1,
            sender_device_id: "9160C327".into(),
            target_device_id: "275DF45D".into(),
            package_name: "com.tencent.mm".into(),
            notification_id: 1,
            device_name: "Xiaomi 16".into(),
            notification_key: "k1".into(),
            category: Some("msg".into()),
            title: "Bob".into(),
            content: "ping".into(),
            timestamp: 1000,
            verify_code: None,
            focus_param: None,
        };
        assert!(dedup.accept(&notif, 1000));
        assert!(!dedup.accept(&notif, 5000));
        assert!(dedup.accept(&notif, 12_000));
    }
}

//! `LiveScreen` (`duo.screen.*`) wire framing and Protobuf codecs.
//!
//! Each control-plane message sent inside a Lyra secondary service channel
//! (`ChannelPayload::Bytes` or `ChannelPayload::Message`) is prefixed with a
//! 5-byte envelope verified against `LiveScreenTool.parseProtobuf`:
//!
//! ```text
//! [0]    u8      message type id (MSG_*)
//! [1..5] u32 LE  protobuf payload length
//! [5..]  [u8]    protobuf payload
//! ```

use mc_proto::pb::{self, DecodedField, Encoder, Field, PbError, decode_varint};

/// Lyra service name for Xiaomi `PhoneMirror` / `LiveScreen`.
pub const SERVICE_MIRROR_CAST: &str = "com.xiaomi.mirror:cast";

/// Alternate synergy service name observed alongside `com.xiaomi.mirror:cast`.
pub const SERVICE_PC_SYNERGY: &str = "pcmanager:synergy";

/// Wire message type ID for `duo.screen.ProtoMouse`.
pub const MSG_MOUSE: u8 = 3;
/// Wire message type ID for `duo.screen.ProtoKeyboard`.
pub const MSG_KEYBOARD: u8 = 4;
/// Wire message type ID for `duo.screen.ProtoScreenConfigurationChanged`.
pub const MSG_SCREEN_CONFIG_CHANGED: u8 = 5;
/// Wire message type ID for `duo.screen.ProtoInputState`.
pub const MSG_INPUT_STATE: u8 = 6;
/// Wire message type ID for `duo.screen.ProtoDrag`.
pub const MSG_DRAG: u8 = 8;
/// Wire message type ID for `duo.screen.ProtoCommand`.
pub const MSG_COMMAND: u8 = 9;
/// Wire message type ID for `duo.screen.ProtoScreenAction`.
pub const MSG_SCREEN_ACTION: u8 = 12;
/// Wire message type ID for `duo.screen.ProtoClipboard`.
pub const MSG_CLIPBOARD: u8 = 13;
/// Wire message type ID for `duo.screen.ProtoValueChanged`.
pub const MSG_VALUE_CHANGED: u8 = 15;
/// Wire message type ID for `duo.screen.ProtoSimpleEvent`.
pub const MSG_SIMPLE_EVENT: u8 = 18;
/// Wire message type ID for `duo.screen.ProtoFinger`.
pub const MSG_FINGER: u8 = 34;
/// Wire message type ID for `duo.screen.ProtoScreenPermission`.
pub const MSG_SCREEN_PERMISSION: u8 = 56;
/// Wire message type ID for `duo.screen.RequestAppScreen`.
pub const MSG_REQUEST_APP_SCREEN: u8 = 62;
/// Wire message type ID for `duo.screen.Trust`.
pub const MSG_TRUST: u8 = 68;
/// Wire message type ID for `duo.screen.ProtoMirrorSettingStatus`.
pub const MSG_MIRROR_SETTING_STATUS: u8 = 69;

/// Error decoding a `LiveScreen` envelope or protobuf payload.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    /// Envelope has fewer than 5 bytes or truncated payload.
    #[error("truncated LiveScreen envelope")]
    Truncated,
    /// Inner protobuf failed to parse.
    #[error("protobuf decode error: {0}")]
    Protobuf(#[from] PbError),
}

/// Wraps a serialized `duo.screen.*` protobuf payload with the 5-byte header.
#[must_use]
pub fn encode_envelope(msg_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(msg_type);
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Unwraps a 5-byte `LiveScreen` channel envelope into `(msg_type, payload)`.
pub fn decode_envelope(raw: &[u8]) -> Result<(u8, &[u8]), WireError> {
    if raw.len() < 5 {
        return Err(WireError::Truncated);
    }
    let len = usize::try_from(u32::from_le_bytes([raw[1], raw[2], raw[3], raw[4]]))
        .map_err(|_| WireError::Truncated)?;
    let end = 5_usize.checked_add(len).ok_or(WireError::Truncated)?;
    if raw.len() < end {
        return Err(WireError::Truncated);
    }
    Ok((raw[0], &raw[5..end]))
}

/// Decodes a protobuf message while skipping 32-bit/64-bit fixed wire types
/// that `mc_proto::pb::decode` rejects.
pub fn decode_pb_lenient(input: &[u8]) -> Result<Vec<DecodedField>, PbError> {
    let mut fields = Vec::new();
    let mut offset = 0;
    while offset < input.len() {
        let (key, used) = decode_varint(&input[offset..])?;
        offset += used;
        let wire_type = (key & 0x07) as u8;
        let number = u32::try_from(key >> 3).map_err(|_| PbError::VarintTooLong)?;
        match wire_type {
            0 => {
                let (value, used) = decode_varint(&input[offset..])?;
                offset += used;
                fields.push(DecodedField {
                    number,
                    value: Field::Varint(value),
                });
            }
            1 => {
                offset = offset.checked_add(8).ok_or(PbError::Truncated)?;
                if offset > input.len() {
                    return Err(PbError::Truncated);
                }
            }
            2 => {
                let (length, used) = decode_varint(&input[offset..])?;
                offset += used;
                let length = usize::try_from(length).map_err(|_| PbError::LengthOverrun)?;
                let end = offset.checked_add(length).ok_or(PbError::LengthOverrun)?;
                if end > input.len() {
                    return Err(PbError::LengthOverrun);
                }
                fields.push(DecodedField {
                    number,
                    value: Field::Bytes(input[offset..end].to_vec()),
                });
                offset = end;
            }
            5 => {
                offset = offset.checked_add(4).ok_or(PbError::Truncated)?;
                if offset > input.len() {
                    return Err(PbError::Truncated);
                }
            }
            other => return Err(PbError::UnsupportedWireType(other)),
        }
    }
    Ok(fields)
}

fn encode_i32(enc: &mut Encoder, field: u32, value: i32) {
    #[allow(clippy::cast_sign_loss)]
    enc.varint(field, i64::from(value) as u64);
}

#[cfg(test)]
#[must_use]
fn varint_i32(fields: &[DecodedField], number: u32) -> Option<i32> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    pb::varint(fields, number).map(|v| v as i32)
}

#[must_use]
fn varint_u32(fields: &[DecodedField], number: u32) -> Option<u32> {
    pb::varint(fields, number).and_then(|v| u32::try_from(v).ok())
}

/// Window layout mode in `duo.screen.RequestAppScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum WindowType {
    /// Mirror the phone's full main display.
    PhoneFullScreen = 0,
    /// Open app in parallel sub-screen mode.
    ParallelScreen = 1,
    /// Open app in a floating window.
    Window = 2,
}

/// Display orientation in `duo.screen.RequestAppScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Orientation {
    /// Landscape orientation.
    Horizontal = 0,
    /// Portrait orientation.
    Vertical = 1,
}

/// Action type in `duo.screen.RequestAppScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum RequestType {
    /// Open the requested screen.
    Open = 0,
    /// Resize an existing screen.
    Resize = 1,
}

/// `duo.screen.RequestAppScreen` (wire message type [`MSG_REQUEST_APP_SCREEN`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAppScreen {
    /// Requested window type (0 = `PHONE_FULL_SCREEN`).
    pub window_type: WindowType,
    /// Orientation (1 = `VERTICAL`, 0 = `HORIZONTAL`).
    pub orientation: Orientation,
    /// Open or resize request.
    pub request_type: RequestType,
    /// Optional Android package name (empty for main screen mirror).
    pub package_name: String,
    /// Desired viewport width in pixels.
    pub screen_width: u32,
    /// Desired viewport height in pixels.
    pub screen_height: u32,
    /// Client-assigned screen id (`0` for main screen).
    pub screen_id: u32,
    /// Display density hint.
    pub screen_density: u32,
    /// `CreateScreenReason` value (`0` = `NONE`).
    pub screen_from: u32,
    /// Activity launch mode (`0` default).
    pub activity_mode: u32,
    /// Pad density hint (`0` default).
    pub screen_density_pad: u32,
}

impl RequestAppScreen {
    /// Default request to mirror the phone's main screen.
    #[must_use]
    pub fn main_screen(width: u32, height: u32) -> Self {
        Self {
            window_type: WindowType::PhoneFullScreen,
            orientation: Orientation::Vertical,
            request_type: RequestType::Open,
            package_name: String::new(),
            screen_width: width,
            screen_height: height,
            screen_id: 0,
            screen_density: 320,
            screen_from: 0,
            activity_mode: 0,
            screen_density_pad: 0,
        }
    }

    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, u64::from(self.window_type as u32))
            .varint(2, u64::from(self.orientation as u32))
            .varint(3, u64::from(self.request_type as u32))
            .opt_text(4, Some(&self.package_name))
            .varint(5, u64::from(self.screen_width))
            .varint(6, u64::from(self.screen_height))
            .varint(7, u64::from(self.screen_id))
            .varint(8, u64::from(self.screen_density))
            .varint(9, u64::from(self.screen_from))
            .varint(10, u64::from(self.activity_mode))
            .varint(11, u64::from(self.screen_density_pad));
        enc.into_vec()
    }
}

/// Actions carried by `duo.screen.ProtoScreenAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ScreenActionKind {
    /// Close one virtual screen.
    CloseScreen = 0,
    /// Switch current task to a new screen.
    SwitchTaskToNewScreen = 1,
    /// Resize virtual screen.
    Resize = 2,
    /// Open an outbound app.
    OpenOutboundApp = 3,
    /// Open main mirror screen (`OPEN_MIRROR_SCREEN`).
    OpenMirrorScreen = 4,
    /// Destroy virtual screen (`DESTROY_SCREEN`).
    DestroyScreen = 5,
    /// Request screen configuration/info sync.
    SyncScreenInfo = 6,
    /// Acknowledge phone's `PREPARE_CHECK` (`PREPARE_RESULT`).
    PrepareResult = 12,
}

/// `duo.screen.ProtoScreenAction` (wire message type [`MSG_SCREEN_ACTION`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtoScreenAction {
    /// Session identifier (`session_id`).
    pub session_id: u64,
    /// Target screen identifier (`screen_id`).
    pub screen_id: u32,
    /// Action enum value.
    pub action: u32,
    /// Viewport width.
    pub width: u32,
    /// Viewport height.
    pub height: u32,
    /// Optional app id.
    pub app_id: String,
    /// `CreateScreenReason` (`open_mirror_screen_from`).
    pub open_mirror_screen_from: u32,
    /// Density hint.
    pub density: u32,
    /// `prepare_result` (`1` = ready).
    pub prepare_result: u32,
    /// Whether display resolution adjustment is supported.
    pub is_support_display_adjust: bool,
}

impl ProtoScreenAction {
    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.session_id != 0 {
            enc.varint(1, self.session_id);
        }
        enc.varint(2, u64::from(self.screen_id))
            .varint(3, u64::from(self.action));
        if self.width != 0 {
            enc.varint(4, u64::from(self.width));
        }
        if self.height != 0 {
            enc.varint(5, u64::from(self.height));
        }
        enc.opt_text(6, Some(&self.app_id));
        if self.open_mirror_screen_from != 0 {
            enc.varint(7, u64::from(self.open_mirror_screen_from));
        }
        if self.density != 0 {
            enc.varint(8, u64::from(self.density));
        }
        if self.prepare_result != 0 {
            enc.varint(12, u64::from(self.prepare_result));
        }
        if self.is_support_display_adjust {
            enc.varint(15, 1);
        }
        enc.into_vec()
    }

    /// Decodes from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = decode_pb_lenient(bytes)?;
        Ok(Self {
            session_id: pb::varint(&fields, 1).unwrap_or(0),
            screen_id: varint_u32(&fields, 2).unwrap_or(0),
            action: varint_u32(&fields, 3).unwrap_or(0),
            width: varint_u32(&fields, 4).unwrap_or(0),
            height: varint_u32(&fields, 5).unwrap_or(0),
            app_id: pb::text(&fields, 6).unwrap_or_default(),
            open_mirror_screen_from: varint_u32(&fields, 7).unwrap_or(0),
            density: varint_u32(&fields, 8).unwrap_or(0),
            prepare_result: varint_u32(&fields, 12).unwrap_or(0),
            is_support_display_adjust: pb::boolean(&fields, 15).unwrap_or(false),
        })
    }
}

/// Configuration event kind in `duo.screen.ProtoScreenConfigurationChanged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ScreenConfiguration {
    /// New mirror screen created (`ON_CREATE`, carries initial `port`, `width`, `height`).
    OnCreate = 0,
    /// Video dimensions or orientation changed (`SIZE_CHANGED`).
    SizeChanged = 1,
    /// Task switch supported.
    SupportSwitchTaskToNewScreen = 2,
    /// Screen hidden (`ON_HIDE`).
    OnHide = 3,
    /// Full-screen mode toggled (`FULL_SCREEN_CHANGED`).
    FullScreenChanged = 4,
    /// Back press warning (`BACK_PRESS_WARNING`).
    BackPressWarning = 5,
    /// Focus updated (`ON_FOCUS`).
    OnFocus = 6,
    /// Pre-flight check before starting mirror stream (`PREPARE_CHECK`).
    PrepareCheck = 12,
}

/// `duo.screen.ProtoScreenConfigurationChanged` (wire message type [`MSG_SCREEN_CONFIG_CHANGED`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct ProtoScreenConfigurationChanged {
    /// Session ID assigned by the phone.
    pub session_id: u64,
    /// Virtual screen ID.
    pub screen_id: u32,
    /// Configuration event enum value (see [`ScreenConfiguration`]).
    pub configuration: u32,
    /// Whether acknowledgement is requested.
    pub ack: bool,
    /// Phone's `MiPlay` WFD RTSP TCP port (non-zero when stream server is ready).
    pub port: u32,
    /// Video frame width in pixels.
    pub width: u32,
    /// Video frame height in pixels.
    pub height: u32,
    /// Whether feature is supported.
    pub support: bool,
    /// Fullscreen indicator.
    pub full_screen: bool,
    /// App package ID if an app subscreen.
    pub app_id: String,
    /// Whether screen is currently landscape.
    pub is_landscape: bool,
    /// Human-readable app name.
    pub app_name: String,
}

impl ProtoScreenConfigurationChanged {
    /// Decodes from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = decode_pb_lenient(bytes)?;
        Ok(Self {
            session_id: pb::varint(&fields, 1).unwrap_or(0),
            screen_id: varint_u32(&fields, 2).unwrap_or(0),
            configuration: varint_u32(&fields, 3).unwrap_or(0),
            ack: pb::boolean(&fields, 4).unwrap_or(false),
            port: varint_u32(&fields, 5).unwrap_or(0),
            width: varint_u32(&fields, 6).unwrap_or(0),
            height: varint_u32(&fields, 7).unwrap_or(0),
            support: pb::boolean(&fields, 8).unwrap_or(false),
            full_screen: pb::boolean(&fields, 9).unwrap_or(false),
            app_id: pb::text(&fields, 11).unwrap_or_default(),
            is_landscape: pb::boolean(&fields, 14).unwrap_or(false),
            app_name: pb::text(&fields, 15).unwrap_or_default(),
        })
    }

    /// Encodes acknowledgement or configuration update to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, self.session_id)
            .varint(2, u64::from(self.screen_id))
            .varint(3, u64::from(self.configuration));
        if self.ack {
            enc.varint(4, 1);
        }
        if self.port != 0 {
            enc.varint(5, u64::from(self.port));
        }
        if self.width != 0 {
            enc.varint(6, u64::from(self.width));
        }
        if self.height != 0 {
            enc.varint(7, u64::from(self.height));
        }
        enc.into_vec()
    }
}

/// Mouse action enum in `duo.screen.ProtoMouse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MouseAction {
    /// Primary button pressed.
    LeftDown = 0,
    /// Primary button released.
    LeftUp = 1,
    /// Secondary button pressed.
    RightDown = 2,
    /// Secondary button released.
    RightUp = 3,
    /// Primary double click.
    LeftDoubleClick = 4,
    /// Cursor moved.
    Move = 5,
    /// Scroll wheel up/forward.
    WheelForward = 6,
    /// Scroll wheel down/backward.
    WheelBackward = 7,
    /// Scroll wheel left.
    WheelLeft = 8,
    /// Scroll wheel right.
    WheelRight = 9,
}

/// `duo.screen.ProtoMouse` (wire message type [`MSG_MOUSE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtoMouse {
    /// Session ID.
    pub session_id: u64,
    /// Target screen ID.
    pub screen_id: u32,
    /// Mouse action.
    pub action: MouseAction,
    /// Modifier/button state bitmask.
    pub state: u32,
    /// X coordinate in target screen pixels.
    pub x: i32,
    /// Y coordinate in target screen pixels.
    pub y: i32,
    /// Scroll delta.
    pub scroll_delta: i32,
    /// Event timestamp in milliseconds.
    pub event_time: u64,
}

impl ProtoMouse {
    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, self.session_id)
            .varint(2, u64::from(self.screen_id))
            .varint(3, u64::from(self.action as u32))
            .varint(4, u64::from(self.state));
        encode_i32(&mut enc, 5, self.x);
        encode_i32(&mut enc, 6, self.y);
        if self.scroll_delta != 0 {
            encode_i32(&mut enc, 7, self.scroll_delta);
        }
        if self.event_time != 0 {
            enc.varint(8, self.event_time);
        }
        enc.into_vec()
    }
}

/// Touch action constants matching Android `MotionEvent` actions (`ACTION_DOWN = 0`, `UP = 1`, `MOVE = 2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TouchAction {
    /// Touch down.
    Down = 0,
    /// Touch up.
    Up = 1,
    /// Touch drag / move.
    Move = 2,
    /// Touch cancel.
    Cancel = 3,
}

/// Single pointer coordinate in `duo.screen.ProtoFinger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FingerCoord {
    /// X coordinate in target screen pixels.
    pub x: i32,
    /// Y coordinate in target screen pixels.
    pub y: i32,
    /// Pointer identifier (`0` for primary touch).
    pub pointer_id: i32,
}

/// `duo.screen.ProtoFinger` (wire message type [`MSG_FINGER`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoFinger {
    /// Session ID.
    pub session_id: u64,
    /// Target screen ID.
    pub screen_id: u32,
    /// Touch action (`0` = down, `1` = up, `2` = move).
    pub action: u32,
    /// Pointer coordinates.
    pub coords: Vec<FingerCoord>,
    /// X precision (usually `1`).
    pub x_precision: i32,
    /// Y precision (usually `1`).
    pub y_precision: i32,
    /// Active pointer count.
    pub pointer_count: i32,
}

impl ProtoFinger {
    /// Convenience constructor for a single-finger touch event.
    #[must_use]
    pub fn single(session_id: u64, screen_id: u32, action: TouchAction, x: i32, y: i32) -> Self {
        Self {
            session_id,
            screen_id,
            action: action as u32,
            coords: vec![FingerCoord {
                x,
                y,
                pointer_id: 0,
            }],
            x_precision: 1,
            y_precision: 1,
            pointer_count: 1,
        }
    }

    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, self.session_id)
            .varint(2, u64::from(self.screen_id))
            .varint(3, u64::from(self.action));
        for coord in &self.coords {
            let mut c = Encoder::new();
            encode_i32(&mut c, 1, coord.x);
            encode_i32(&mut c, 2, coord.y);
            encode_i32(&mut c, 3, coord.pointer_id);
            enc.bytes(4, c.as_slice());
        }
        encode_i32(&mut enc, 5, self.x_precision);
        encode_i32(&mut enc, 6, self.y_precision);
        encode_i32(&mut enc, 7, self.pointer_count);
        enc.into_vec()
    }
}

/// Key event payload inside `duo.screen.ProtoKeyboard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtoKeyEvent {
    /// Android or HID keycode.
    pub code: i32,
    /// Modifier state bitmask (`meta_info`).
    pub meta_info: i32,
    /// Whether key is pressed (`true`) or released (`false`).
    pub down: bool,
}

/// `duo.screen.ProtoKeyboard` (wire message type [`MSG_KEYBOARD`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoKeyboard {
    /// Session ID.
    pub session_id: u64,
    /// Screen ID.
    pub screen_id: u32,
    /// Optional structured key event.
    pub key_event: Option<ProtoKeyEvent>,
    /// Optional UTF-8 text commit.
    pub text: String,
    /// Whether `key_event.code` is an Android `KeyEvent.KEYCODE_*`.
    pub is_android_key: bool,
}

impl ProtoKeyboard {
    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, self.session_id)
            .varint(2, u64::from(self.screen_id));
        if let Some(ev) = self.key_event {
            let mut inner = Encoder::new();
            encode_i32(&mut inner, 1, ev.code);
            encode_i32(&mut inner, 2, ev.meta_info);
            inner.varint(3, u64::from(ev.down));
            enc.bytes(3, inner.as_slice());
        }
        enc.opt_text(4, Some(&self.text));
        if self.is_android_key {
            enc.varint(5, 1);
        }
        enc.into_vec()
    }
}

/// System navigation commands in `duo.screen.ProtoCommand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum CommandType {
    /// Android Home key (`HOME = 0`).
    Home = 0,
    /// Android Back key (`BACK = 1`).
    Back = 1,
    /// Android Overview / Recents key (`MENU = 2`).
    Menu = 2,
}

/// `duo.screen.ProtoCommand` (wire message type [`MSG_COMMAND`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtoCommand {
    /// Target screen ID.
    pub screen_id: u32,
    /// Key press (`true`) or release (`false`).
    pub down: bool,
    /// Navigation command type.
    pub command_type: CommandType,
}

impl ProtoCommand {
    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, u64::from(self.screen_id))
            .varint(2, u64::from(self.down))
            .varint(3, u64::from(self.command_type as u32));
        enc.into_vec()
    }
}

/// `duo.screen.ProtoScreenPermission` (wire message type [`MSG_SCREEN_PERMISSION`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtoScreenPermission {
    /// Session ID assigned by the phone.
    pub session_id: u64,
    /// Requesting device ID.
    pub device_id: String,
    /// Permission state reported by phone (`3` = requesting confirmation, `1` = granted, `2` = denied).
    pub permission_state: u32,
}

impl ProtoScreenPermission {
    /// Decodes from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = decode_pb_lenient(bytes)?;
        Ok(Self {
            session_id: pb::varint(&fields, 1).unwrap_or(0),
            device_id: pb::text(&fields, 2).unwrap_or_default(),
            permission_state: varint_u32(&fields, 3).unwrap_or(0),
        })
    }
}

/// `duo.screen.ProtoSimpleEvent` (wire message type [`MSG_SIMPLE_EVENT`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtoSimpleEvent {
    /// Session ID.
    pub session_id: u64,
    /// Event enum number.
    pub event: u32,
    /// Optional string payload.
    pub v_str: String,
    /// Optional uint32 value.
    pub v_uint32: u32,
    /// Optional uint64 value.
    pub v_uint64: u64,
    /// Optional bool value.
    pub v_bool: bool,
}

impl ProtoSimpleEvent {
    /// Decodes from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = decode_pb_lenient(bytes)?;
        Ok(Self {
            session_id: pb::varint(&fields, 1).unwrap_or(0),
            event: varint_u32(&fields, 2).unwrap_or(0),
            v_str: pb::text(&fields, 3).unwrap_or_default(),
            v_uint32: varint_u32(&fields, 4).unwrap_or(0),
            v_uint64: pb::varint(&fields, 5).unwrap_or(0),
            v_bool: pb::boolean(&fields, 6).unwrap_or(false),
        })
    }

    /// Serializes to protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, self.session_id)
            .varint(2, u64::from(self.event))
            .opt_text(3, Some(&self.v_str));
        if self.v_uint32 != 0 {
            enc.varint(4, u64::from(self.v_uint32));
        }
        if self.v_uint64 != 0 {
            enc.varint(5, self.v_uint64);
        }
        if self.v_bool {
            enc.varint(6, 1);
        }
        enc.into_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_round_trips() {
        let body = b"\x08\x01\x10\x02";
        let framed = encode_envelope(MSG_SCREEN_CONFIG_CHANGED, body);
        assert_eq!(&framed[..5], &[5, 4, 0, 0, 0]);
        let (msg_type, payload) = decode_envelope(&framed).expect("decode envelope");
        assert_eq!(msg_type, MSG_SCREEN_CONFIG_CHANGED);
        assert_eq!(payload, body);
    }

    #[test]
    fn proto_screen_config_changed_decodes_real_fields() {
        let raw = ProtoScreenConfigurationChanged {
            session_id: 42,
            screen_id: 1,
            configuration: ScreenConfiguration::OnCreate as u32,
            ack: true,
            port: 37_214,
            width: 1220,
            height: 2712,
            support: true,
            full_screen: true,
            app_id: "com.android.launcher".to_owned(),
            is_landscape: false,
            app_name: String::new(),
        }
        .encode();
        let decoded = ProtoScreenConfigurationChanged::decode(&raw).expect("decode");
        assert_eq!(decoded.session_id, 42);
        assert_eq!(decoded.screen_id, 1);
        assert_eq!(decoded.port, 37_214);
        assert_eq!(decoded.width, 1220);
        assert_eq!(decoded.height, 2712);
        assert!(decoded.ack);
    }

    #[test]
    fn proto_mouse_and_finger_encode_signed_and_nested_coords() {
        let mouse = ProtoMouse {
            session_id: 7,
            screen_id: 0,
            action: MouseAction::WheelBackward,
            state: 0,
            x: 540,
            y: 960,
            scroll_delta: -3,
            event_time: 123_456,
        }
        .encode();
        let fields = decode_pb_lenient(&mouse).expect("mouse pb");
        assert_eq!(pb::varint(&fields, 5), Some(540));
        assert_eq!(varint_i32(&fields, 7), Some(-3));

        let finger = ProtoFinger::single(7, 0, TouchAction::Down, 300, 700).encode();
        let f_fields = decode_pb_lenient(&finger).expect("finger pb");
        let coord = pb::bytes(&f_fields, 4).expect("coord bytes");
        let c_fields = decode_pb_lenient(coord).expect("coord pb");
        assert_eq!(varint_i32(&c_fields, 1), Some(300));
        assert_eq!(varint_i32(&c_fields, 2), Some(700));
        assert_eq!(varint_i32(&c_fields, 3), Some(0));
    }

    #[test]
    fn proto_screen_action_and_command_encode_cleanly() {
        let action = ProtoScreenAction {
            session_id: 9,
            screen_id: 0,
            action: ScreenActionKind::OpenMirrorScreen as u32,
            width: 1080,
            height: 2400,
            prepare_result: 1,
            is_support_display_adjust: true,
            ..ProtoScreenAction::default()
        };
        let encoded = action.encode();
        let decoded = ProtoScreenAction::decode(&encoded).expect("decode action");
        assert_eq!(decoded.session_id, 9);
        assert_eq!(decoded.action, ScreenActionKind::OpenMirrorScreen as u32);
        assert_eq!(decoded.prepare_result, 1);
        assert!(decoded.is_support_display_adjust);

        let cmd = ProtoCommand {
            screen_id: 1,
            down: true,
            command_type: CommandType::Back,
        }
        .encode();
        let c_fields = decode_pb_lenient(&cmd).expect("command pb");
        assert_eq!(pb::varint(&c_fields, 1), Some(1));
        assert_eq!(pb::varint(&c_fields, 2), Some(1));
        assert_eq!(pb::varint(&c_fields, 3), Some(1));
    }
}

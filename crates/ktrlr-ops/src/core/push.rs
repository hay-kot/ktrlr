//! Push notifications to a phone. The daemon keeps the phones that registered with it and sends each a sealed note through a
//! relay when something needs the person. No input type here derives `Debug` and no reply holds a key or a handle.

use clap::Args;
use ktrlr_kernel::Timestamp;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Effect, Layer, Op, Spec, Validate, invalid};

const TOOLSET: &str = "push";

const MAX_DEVICE: usize = 128;
const MAX_NAME: usize = 200;
const MAX_HANDLE: usize = 2048;
const MAX_RELAY: usize = 512;
const MAX_KEY: usize = 64;

fn check_device(device: &str) -> Result<(), RpcError> {
    if device.is_empty() || device.len() > MAX_DEVICE || !device.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        return Err(invalid(format!("device is 1 to {MAX_DEVICE} letters, digits, -, _ or .")));
    }
    Ok(())
}

/// Names the field and never the value: two of them are secrets.
fn check_word(what: &str, value: &str, max: usize) -> Result<(), RpcError> {
    if value.is_empty() || value.len() > max || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid(format!("{what} is 1 to {max} printable ASCII characters with no spaces")));
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PushRegisterIn {
    /// The daemon that sends to the phone. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// A random id the phone makes, not a hardware id. Registering it again replaces the phone.
    #[arg(long)]
    pub device: String,
    /// What to call the phone in `push.list`.
    #[arg(long)]
    pub name: String,
    /// What the relay answered for the phone's device token.
    #[arg(long)]
    pub handle: String,
    /// The relay that made the handle.
    #[arg(long)]
    pub relay: String,
    /// A random 256-bit key in standard base64, which the phone makes. Notes are sealed with it.
    #[arg(long)]
    pub key: String,
    /// Put the question's text in the note, which the phone then shows. Default: false.
    #[serde(default)]
    #[arg(long)]
    pub show_question: bool,
}

impl Validate for PushRegisterIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_device(&self.device)?;
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_NAME || self.name.chars().any(char::is_control) {
            return Err(invalid(format!("name is 1 to {MAX_NAME} characters")));
        }
        check_word("handle", &self.handle, MAX_HANDLE)?;
        check_word("relay", &self.relay, MAX_RELAY)?;
        check_word("key", &self.key, MAX_KEY)
    }
}

/// A registered phone, without its secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushPhoneView {
    pub machine: String,
    pub device: String,
    pub name: String,
    pub show_question: bool,
    /// The phone registered at another relay, or the relay refused its handle. Nothing is sent to it until it registers again.
    pub stale: bool,
    pub registered_at: Timestamp,
}

pub struct PushRegister;

impl Op for PushRegister {
    const SPEC: Spec = Spec {
        name: "push.register",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Register a phone for push notifications",
        guidance: "Adds the phone, or replaces the one with the same device id. The daemon then sends it a sealed note for each new `needs` notification, through the relay in `push.relay` of daemon.json. \
                   Register at the relay that `push.list` answers, and take the handle from it.",
    };
    type In = PushRegisterIn;
    type Out = PushPhoneView;
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct PushDeviceIn {
    /// The daemon the phone is registered with. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
    /// The phone's device id, as `push.list` shows it.
    #[arg(index = 1)]
    pub device: String,
}

impl Validate for PushDeviceIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_device(&self.device)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushUnregisterOut {
    pub machine: String,
    pub device: String,
    /// False when no such phone was registered.
    pub removed: bool,
}

pub struct PushUnregister;

impl Op for PushUnregister {
    const SPEC: Spec = Spec { name: "push.unregister", effect: Effect::Write, layer: Layer::Core, toolset: TOOLSET, summary: "Stop push notifications to a phone", guidance: "" };
    type In = PushDeviceIn;
    type Out = PushUnregisterOut;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushTestOut {
    pub machine: String,
    pub device: String,
    /// The relay took the note.
    pub sent: bool,
    /// The relay's HTTP status. Absent when it was not asked or did not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Why nothing was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub struct PushTest;

impl Op for PushTest {
    const SPEC: Spec = Spec {
        name: "push.test",
        effect: Effect::Write,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Send a test notification to a phone now",
        guidance: "Sends at once, whether or not someone uses a desktop app, and answers what the relay said.",
    };
    type In = PushDeviceIn;
    type Out = PushTestOut;
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, Args)]
pub struct PushListIn {
    /// The daemon to ask. Default: local.
    #[serde(default = "crate::core::machines::local")]
    #[arg(long, default_value = ktrlr_kernel::LOCAL_MACHINE)]
    pub machine: String,
}

impl Validate for PushListIn {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PushListOut {
    pub machine: String,
    /// The relay in use, from `push.relay` in daemon.json. Empty when push is off.
    pub relay: String,
    pub phones: Vec<PushPhoneView>,
}

pub struct PushList;

impl Op for PushList {
    const SPEC: Spec = Spec {
        name: "push.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the phones that get push notifications",
        guidance: "Answers the relay in use and the registered phones. It never answers a key or a handle.",
    };
    type In = PushListIn;
    type Out = PushListOut;
}

//! Pair a phone: a QR code the Ktrlr iPhone app scans to add this hub, with its addresses and its ssh host key.
//!
//! The daemon has no pairing op, listener or token (Hayden, t-6gyd80sw). The dialog reads what it shows through the existing
//! terminal.hc op, which runs one read-only script on the machine (hc exec), so the facts are the machine's own and not this
//! app's disk. The code holds no secret: the phone's key still goes into authorized_keys by hand.
//!
//! The format is crates/ktrlr-mobile/src/pairing.rs's. That crate is outside this workspace, so the encoder here is a second
//! one, and both are tested against crates/ktrlr-mobile/tests/fixtures/pairing-v1.link.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::settings::{color as c, z};
use crate::ui::form::error_band;
use crate::ui::{Button, ButtonKind, Dialog, Icon, connection_strip, tokens};

const LINK_PREFIX: &str = "ktrlr://pair#";
const VERSION: u32 = 1;
const QR_SIDE: f32 = 220.0;
/// Modules of light margin around the code, which a scanner needs to find it.
const QUIET_ZONE: usize = 4;
/// Seconds hc exec may take. The Tailscale CLI answers from a local socket; a stuck one must not hold the dialog.
const PROBE_TIMEOUT_SECS: u32 = 20;

/// Prints key=value lines about the machine it runs on. POSIX sh, read-only.
///
/// An extra address is printed only when something answers for it: the tailscale line is left out when the CLI is missing or
/// gives nothing, so a machine without Tailscale shows no trace of it.
const PROBE: &str = r#"echo "user=$(id -un)"
if n=$(scutil --get LocalHostName 2>/dev/null) && [ -n "$n" ]; then echo "host=$n.local"; else echo "host=$(hostname)"; fi
p=$(awk 'tolower($1)=="port"{print $2; exit}' /etc/ssh/sshd_config 2>/dev/null)
[ -n "$p" ] || p=22
echo "port=$p"
for k in ed25519 ecdsa; do
  f=/etc/ssh/ssh_host_"$k"_key.pub
  if [ -r "$f" ]; then echo "key=$(cat "$f")"; break; fi
done
if command -v nc >/dev/null 2>&1; then
  if nc -z -w 2 127.0.0.1 "$p" >/dev/null 2>&1; then echo sshd=open; else echo sshd=closed; fi
fi
t=$(command -v tailscale 2>/dev/null || true)
if [ -z "$t" ]; then
  for c in /usr/local/bin/tailscale /opt/homebrew/bin/tailscale /Applications/Tailscale.app/Contents/MacOS/Tailscale; do
    if [ -x "$c" ]; then t=$c; break; fi
  done
fi
if [ -n "$t" ]; then
  s=$("$t" status --json --peers=false 2>/dev/null | tr -d '\n')
  [ -n "$s" ] && echo "tailscale=$s"
fi
exit 0
"#;

/// The terminal.hc arguments that read a machine's pairing facts. KTRLR_PAIR_PROBE replaces the script, so a screenshot or a
/// test shows made-up facts and never this computer's user, name or host key.
pub fn probe_args() -> Vec<String> {
    let script = std::env::var("KTRLR_PAIR_PROBE").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| PROBE.to_owned());
    ["exec", "--timeout", &PROBE_TIMEOUT_SECS.to_string(), "sh", "-c", &script].map(str::to_owned).to_vec()
}

/// The probe's output from a terminal.hc reply, or why the machine could not run it.
pub fn probe_answer(reply: Result<serde_json::Value, String>) -> Result<String, String> {
    let reply = reply?;
    match reply["code"].as_i64() {
        Some(0) => Ok(reply["stdout"].as_str().unwrap_or_default().to_owned()),
        code => {
            let said = reply["stderr"].as_str().map(str::trim).filter(|s| !s.is_empty());
            Err(said.map(str::to_owned).unwrap_or_else(|| format!("The machine could not be asked (hc exec ended with {}).", code.map_or_else(|| "no code".to_owned(), |c| c.to_string()))))
        }
    }
}

/// An address of the machine beside its LAN one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Extra {
    pub label: String,
    pub host: String,
}

/// What a pairing code says about a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub name: String,
    pub user: String,
    pub host: String,
    pub port: u16,
    /// OpenSSH "type base64", without the comment.
    pub host_key: String,
    /// Some(false) when nothing answers on the ssh port. None when the machine could not check.
    pub sshd_open: Option<bool>,
    pub extras: Vec<Extra>,
}

/// Reads the probe's output. The phone names the hub by the probe's name line, else by this computer's host name, else by the
/// machine's ktrlr name.
pub fn parse_probe(machine: &str, stdout: &str) -> Result<Facts, String> {
    let value = |key: &str| stdout.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).map(str::trim).filter(|v| !v.is_empty());
    let user = value("user").ok_or("The machine did not say which user it runs as.")?.to_owned();
    let host = value("host").ok_or("The machine did not say its host name.")?.to_owned();
    let port = match value("port") {
        Some(text) => text.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("The machine's sshd_config has a port that does not read: {text}"))?,
        None => 22,
    };
    let key = value("key").ok_or(
        "This machine has no ssh host key, so nothing can connect to it over ssh. Turn on Remote Login (System Settings > General > Sharing on a Mac) or install an ssh server, then open this again.",
    )?;
    let mut fields = key.split_whitespace();
    let host_key = match (fields.next(), fields.next()) {
        (Some(kind), Some(blob)) if STANDARD.decode(blob).is_ok() => format!("{kind} {blob}"),
        _ => return Err("The machine's ssh host key does not read.".into()),
    };
    let sshd_open = value("sshd").map(|state| state == "open");
    let extras = value("tailscale").and_then(tailscale_extra).into_iter().filter(|extra| extra.host != host).collect();
    let name = value("name").map(str::to_owned).unwrap_or_else(|| if machine == "local" { host.trim_end_matches(".local").to_owned() } else { machine.to_owned() });
    Ok(Facts { name, user, host, port, host_key, sshd_open, extras })
}

/// The machine's Tailscale address from "tailscale status --json": its MagicDNS name, else its first address, and only while
/// Tailscale is running. A name outlives an address change.
fn tailscale_extra(json: &str) -> Option<Extra> {
    let status: serde_json::Value = serde_json::from_str(json).ok()?;
    if status["BackendState"] != "Running" {
        return None;
    }
    let own = &status["Self"];
    let name = own["DNSName"].as_str().map(|n| n.trim_end_matches('.')).filter(|n| !n.is_empty());
    let host = name.or_else(|| own["TailscaleIPs"].as_array()?.first()?.as_str())?;
    Some(Extra { label: "Tailscale".into(), host: host.to_owned() })
}

#[derive(Serialize)]
struct Wire<'a> {
    v: u32,
    #[serde(skip_serializing_if = "str::is_empty")]
    name: &'a str,
    user: &'a str,
    host: &'a str,
    port: u16,
    host_key: &'a str,
    #[serde(skip_serializing_if = "<[Extra]>::is_empty")]
    routes: &'a [Extra],
}

/// The link the phone reads, as the QR code holds it.
pub fn link(facts: &Facts) -> String {
    let wire = Wire { v: VERSION, name: &facts.name, user: &facts.user, host: &facts.host, port: facts.port, host_key: &facts.host_key, routes: &facts.extras };
    let json = serde_json::to_vec(&wire).expect("pairing facts serialize");
    format!("{LINK_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
}

/// The SHA256 fingerprint ssh prints for a host key, which the phone shows too.
pub fn fingerprint(host_key: &str) -> Option<String> {
    let blob = STANDARD.decode(host_key.split_whitespace().nth(1)?).ok()?;
    Some(format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(blob))))
}

/// The QR code of text as rows of modules, true for dark.
fn modules(text: &str) -> Result<Vec<Vec<bool>>, String> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).map_err(|e| format!("The pairing code does not fit a QR code: {e}"))?;
    let width = code.width();
    let dark: Vec<bool> = code.to_colors().into_iter().map(|color| color == qrcode::Color::Dark).collect();
    Ok(dark.chunks(width).map(<[bool]>::to_vec).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub enum PairPhoneEvent {
    Close,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Loading,
    Ready {
        facts: Facts,
        link: String,
        modules: Vec<Vec<bool>>,
    },
    /// The machine answered, and what it said cannot make a code.
    Failed(String),
    /// The machine did not answer.
    Unreachable(String),
}

pub struct PairPhone {
    machine: String,
    state: State,
    copied: bool,
    focus: FocusHandle,
    _keys: Subscription,
}

impl EventEmitter<PairPhoneEvent> for PairPhone {}

impl PairPhone {
    pub fn loading(machine: String, cx: &mut Context<Self>) -> Self {
        let weak = cx.entity().downgrade();
        // The window's other key handlers must not see Esc or Enter while this is open.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let k = &event.keystroke;
            if let Some(answer) = crate::ui::dialog::key_answer(&k.key, &k.modifiers, false) {
                weak.update(cx, |this, cx| match answer {
                    crate::ui::dialog::Answer::Cancel => cx.emit(PairPhoneEvent::Close),
                    crate::ui::dialog::Answer::Confirm => this.copy_link(cx),
                })
                .ok();
                cx.stop_propagation();
            }
        });
        PairPhone { machine, state: State::Loading, copied: false, focus: cx.focus_handle(), _keys: keys }
    }

    /// The probe's answer: terminal.hc's stdout, or why the machine could not be asked.
    pub fn set_probe(&mut self, answer: Result<String, String>, cx: &mut Context<Self>) {
        self.state = match answer {
            Err(error) => State::Unreachable(error),
            Ok(stdout) => match parse_probe(&self.machine, &stdout).and_then(|facts| {
                let link = link(&facts);
                modules(&link).map(|modules| State::Ready { facts, link, modules })
            }) {
                Ok(ready) => ready,
                Err(message) => State::Failed(message),
            },
        };
        cx.notify();
    }

    pub fn is_loading(&self) -> bool {
        self.state == State::Loading
    }

    fn copy_link(&mut self, cx: &mut Context<Self>) {
        let State::Ready { link, .. } = &self.state else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
        self.copied = true;
        cx.notify();
    }

    fn place(&self) -> String {
        if self.machine == "local" { "this computer".to_owned() } else { self.machine.clone() }
    }

    /// The code on a light plate with dark modules in every theme: a scanner reads dark on light, so the two theme inks swap on a
    /// dark theme instead of drawing the code inverted.
    fn code(modules: Vec<Vec<bool>>) -> Div {
        let (ink, ground) = (c("foreground"), c("background"));
        let (dark, light) = if ink.l <= ground.l { (ink, ground) } else { (ground, ink) };
        div().flex_none().size(z(QR_SIDE)).rounded(z(tokens::radius::LG)).bg(light).overflow_hidden().child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let count = modules.len() + 2 * QUIET_ZONE;
                    let step = bounds.size.width / count as f32;
                    // Whole device pixels: a module edge that lands between pixels blurs, and a blurred code scans badly.
                    let scale = window.scale_factor();
                    let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
                    for (row, line) in modules.iter().enumerate() {
                        for (col, _) in line.iter().enumerate().filter(|(_, on)| **on) {
                            let left = snap(bounds.origin.x + step * (col + QUIET_ZONE) as f32);
                            let top = snap(bounds.origin.y + step * (row + QUIET_ZONE) as f32);
                            let right = snap(bounds.origin.x + step * (col + QUIET_ZONE + 1) as f32);
                            let bottom = snap(bounds.origin.y + step * (row + QUIET_ZONE + 1) as f32);
                            window.paint_quad(fill(Bounds::from_corners(point(left, top), point(right, bottom)), dark));
                        }
                    }
                },
            )
            .size_full(),
        )
    }

    fn fact(label: impl Into<SharedString>, value: String) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(z(2.0))
            .child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(label.into()))
            .child(div().text_size(z(tokens::text::BODY)).text_color(c("foreground")).font_family(crate::ui::mono()).child(value))
    }

    fn facts(facts: &Facts) -> Div {
        let address = if facts.port == 22 { format!("{}@{}", facts.user, facts.host) } else { format!("{}@{} port {}", facts.user, facts.host, facts.port) };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(z(10.0))
            .child(Self::fact("Address", address))
            .children(facts.extras.iter().map(|extra| Self::fact(extra.label.clone(), extra.host.clone())))
            .children(fingerprint(&facts.host_key).map(|print| Self::fact("Host key", print)))
            .when(facts.sshd_open == Some(false), |d| {
                d.child(
                    div()
                        .debug_selector(|| "pair-phone-sshd-closed".into())
                        .flex()
                        .gap(z(6.0))
                        .text_size(z(tokens::text::BODY))
                        .text_color(c("muted"))
                        .child(crate::ui::icon(Icon::Alert, 14.0, crate::ui::warm()))
                        .child(format!("Nothing answers on port {} here. Turn on Remote Login (System Settings > General > Sharing on a Mac) so the phone can connect.", facts.port)),
                )
            })
    }

    fn waiting() -> Div {
        div()
            .flex_none()
            .size(z(QR_SIDE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .child(crate::ui::status_mark::spinner(16.0, c("dim")))
    }
}

impl Render for PairPhone {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let weak = cx.entity().downgrade();
        let ready = matches!(self.state, State::Ready { .. });
        // The body is as tall as the code in every state, so the answer moves nothing.
        let body = div().flex().gap(z(20.0)).min_h(z(QR_SIDE));
        let body = match &self.state {
            State::Ready { facts, modules, .. } => body.child(Self::code(modules.clone())).child(Self::facts(facts)),
            _ => body.child(Self::waiting()).child(div().flex_1()),
        };
        let help = div()
            .text_size(z(tokens::text::BODY))
            .text_color(c("muted"))
            .child("In Ktrlr on the iPhone, open Add a device and scan this code. Then add the iPhone's key to ~/.ssh/authorized_keys here, as the phone shows.");
        let (error, strip) = match &self.state {
            State::Failed(message) => (Some(message.clone()), None),
            State::Unreachable(error) => (None, connection_strip::strip("pair-phone-strip", vec![connection_strip::line(&self.place(), error)])),
            _ => (None, None),
        };
        let mut dialog = Dialog::new("pair-phone-panel", "Pair a phone", Icon::Monitor).child(body).child(help);
        if self.machine != "local" {
            dialog = dialog.subtitle(self.machine.clone());
        }
        if let Some(strip) = strip {
            dialog = dialog.child(strip);
        }
        div().id("pair-phone").absolute().inset_0().track_focus(&self.focus).child(
            dialog
                .error(error.map(|message| error_band(message, None)))
                .actions(
                    Button::new("pair-phone-close", "Done", ButtonKind::Secondary).on_click(cx.listener(|_, _, _, cx| cx.emit(PairPhoneEvent::Close))),
                    Button::new("pair-phone-copy", if self.copied { "Link copied" } else { "Copy link" }, ButtonKind::Primary)
                        .kbd("\u{21b5}")
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.copy_link(cx))),
                )
                .on_dismiss(move |_, cx| {
                    weak.update(cx, |_, cx| cx.emit(PairPhoneEvent::Close)).ok();
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not super::*: gpui's glob import brings its own test attribute.
    use super::{Extra, Facts, fingerprint, link, modules, parse_probe, probe_answer, tailscale_extra};
    use serde_json::json;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const TAILSCALE: &str = r#"tailscale={"BackendState":"Running","Self":{"DNSName":"studio.tail1234.ts.net.","TailscaleIPs":["100.64.0.7","fd7a::7"]}}"#;

    fn sample() -> Facts {
        Facts {
            name: "studio".into(),
            user: "demo".into(),
            host: "studio.local".into(),
            port: 22,
            host_key: KEY.into(),
            sshd_open: Some(true),
            extras: vec![Extra { label: "Tailscale".into(), host: "studio.tail1234.ts.net".into() }],
        }
    }

    #[test]
    fn the_probe_reads_into_the_facts_a_code_holds() {
        let key_line = format!("key={KEY} root@studio");
        let full = ["user=demo", "host=studio.local", "port=22", &key_line, "sshd=open", TAILSCALE].join("\n");
        assert_eq!(parse_probe("local", &full), Ok(sample()), "the key's comment is dropped and this computer is named by its host");

        let plain = ["user=demo", "host=box", "port=2200", &key_line, "sshd=closed"].join("\n");
        let facts = parse_probe("box-1", &plain).unwrap();
        assert_eq!((facts.name.as_str(), facts.port, facts.sshd_open, facts.extras.len()), ("box-1", 2200, Some(false), 0), "another machine keeps its ktrlr name, and no Tailscale means no extra");

        let minimal = ["user=demo", "host=box", &key_line].join("\n");
        let facts = parse_probe("local", &minimal).unwrap();
        assert_eq!((facts.port, facts.sshd_open), (22, None), "no port line is 22, and a machine without nc cannot say whether sshd answers");

        let named = ["name=Demo hub", "user=demo", "host=127.0.0.1", "port=7796", &key_line].join("\n");
        assert_eq!(parse_probe("local", &named).unwrap().name, "Demo hub");
    }

    #[gpui::test]
    fn the_dialog_waits_then_shows_the_code_or_why_there_is_none(cx: &mut gpui::TestAppContext) {
        use super::{PairPhone, State};
        use gpui::AppContext as _;
        let dialog = cx.new(|cx| PairPhone::loading("local".to_owned(), cx));
        dialog.update(cx, |dialog, cx| {
            assert!(dialog.is_loading());
            dialog.set_probe(Ok(format!("user=demo\nhost=studio.local\nkey={KEY}\n")), cx);
            let State::Ready { facts, link, modules } = &dialog.state else { panic!("a machine that answered has a code: {:?}", dialog.state) };
            assert_eq!((facts.name.as_str(), link.starts_with("ktrlr://pair#"), modules.is_empty()), ("studio", true, false));
            dialog.set_probe(Ok("user=demo\nhost=studio.local\n".to_owned()), cx);
            assert!(matches!(&dialog.state, State::Failed(why) if why.contains("Remote Login")), "{:?}", dialog.state);
            dialog.set_probe(Err("box is offline".to_owned()), cx);
            assert_eq!(dialog.state, State::Unreachable("box is offline".to_owned()), "a machine that did not answer goes to the strip");
            assert!(!dialog.is_loading());
        });
    }

    #[test]
    fn a_reply_gives_the_probes_output_or_why_it_did_not_run() {
        assert_eq!(probe_answer(Ok(json!({ "code": 0, "stdout": "user=demo\n", "stderr": "" }))), Ok("user=demo\n".to_owned()));
        assert_eq!(probe_answer(Ok(json!({ "code": 127, "stdout": "", "stderr": "sh: not found\n" }))), Err("sh: not found".to_owned()));
        assert!(probe_answer(Ok(json!({ "code": 124, "stdout": "", "stderr": "" }))).unwrap_err().contains("124"));
        assert_eq!(probe_answer(Err("box is offline".to_owned())), Err("box is offline".to_owned()));
    }

    #[test]
    fn a_probe_that_cannot_make_a_code_says_why() {
        let key_line = format!("key={KEY}");
        let cases = [
            ("no user", vec!["host=box", &key_line], "which user"),
            ("no host", vec!["user=demo", &key_line], "host name"),
            ("no host key", vec!["user=demo", "host=box"], "Remote Login"),
            ("a key that is not one", vec!["user=demo", "host=box", "key=ssh-ed25519 ???"], "does not read"),
            ("a port that is not one", vec!["user=demo", "host=box", "port=ssh", &key_line], "port"),
        ];
        for (what, lines, expected) in cases {
            let error = parse_probe("local", &lines.join("\n")).unwrap_err();
            assert!(error.contains(expected), "{what}: {error}");
        }
    }

    #[test]
    fn tailscale_gives_an_extra_address_only_while_it_runs() {
        let cases = [
            ("running, with a name", r#"{"BackendState":"Running","Self":{"DNSName":"studio.tail1234.ts.net.","TailscaleIPs":["100.64.0.7"]}}"#, Some("studio.tail1234.ts.net")),
            ("running, no name", r#"{"BackendState":"Running","Self":{"DNSName":"","TailscaleIPs":["100.64.0.7"]}}"#, Some("100.64.0.7")),
            ("stopped", r#"{"BackendState":"Stopped","Self":{"DNSName":"studio.tail1234.ts.net."}}"#, None),
            ("signed out", r#"{"BackendState":"NeedsLogin","Self":{}}"#, None),
            ("running, nothing to dial", r#"{"BackendState":"Running","Self":{}}"#, None),
            ("not json", "tailscale: not running", None),
        ];
        for (what, text, expected) in cases {
            assert_eq!(tailscale_extra(text).map(|extra| extra.host).as_deref(), expected, "{what}");
        }
    }

    #[test]
    fn an_extra_that_repeats_the_lan_host_is_left_out() {
        let text = ["user=demo", "host=studio.tail1234.ts.net", &format!("key={KEY}"), TAILSCALE].join("\n");
        assert!(parse_probe("local", &text).unwrap().extras.is_empty());
    }

    #[test]
    fn the_link_is_the_one_the_phone_reads() {
        let fixture = include_str!("../crates/ktrlr-mobile/tests/fixtures/pairing-v1.link").trim();
        assert_eq!(link(&sample()), fixture);
        let lan_only = link(&Facts { extras: vec![], name: String::new(), ..sample() });
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, lan_only.strip_prefix("ktrlr://pair#").unwrap()).unwrap();
        let json = String::from_utf8(bytes).unwrap();
        assert!(!json.contains("routes") && !json.contains("name") && !json.to_lowercase().contains("tailscale"), "a machine with one address says nothing of others: {json}");
    }

    #[test]
    fn the_fingerprint_is_the_one_ssh_prints() {
        assert_eq!(fingerprint(KEY).as_deref(), Some("SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU"));
        assert_eq!(fingerprint("ssh-ed25519"), None);
    }

    #[test]
    fn the_code_is_a_square_of_modules_with_the_finder_corner_dark() {
        let grid = modules(&link(&sample())).unwrap();
        assert!(grid.len() >= 21 && grid.iter().all(|row| row.len() == grid.len()));
        assert!(grid[0][..7].iter().all(|on| *on), "the top-left finder pattern's first row");
        assert!(!grid[7][0], "and the separator under it");
    }
}

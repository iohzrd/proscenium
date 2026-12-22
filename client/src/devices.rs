//! The devices page, opened from Preferences: the devices of the identity, removing one,
//! enrolling a new device with a link code, and joining another device's identity with a
//! link code scanned, where there is a camera, or pasted.

use crate::align::AlignLabel;
use crate::app::{close_scanner, go_back, show_scanner};
use crate::bridge::Node;
use crate::clock::{date_time_tooltip, time_ago};
use crate::haptics;
use crate::qr::{QrMatrix, code_element};
use crate::scanner::{self, ScanEvent, Scanner};
use crate::translate::{tr, tr_key, tr_n};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Size, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FontWeight,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, TestSupportExt,
    Window, div, prelude::*, rems,
};
use node::api;
use node::host::LinkProgress;
use protocol::{DeviceEntry, LinkQrPayload, Pubkey, now_millis, short_id};
use std::sync::Arc;
use std::time::Duration;

/// The longest relay URL a link code may name.
const MAX_RELAY_URL_LENGTH: usize = 2048;
/// The latest expiry a link code may name, in Unix ms: 2^53 - 1.
const MAX_EXPIRY: u64 = (1 << 53) - 1;

/// A link secret: 32 bytes in base64, standard or URL-safe, with at most one padding
/// character.
fn is_secret(secret: &str) -> bool {
    let body = secret.strip_suffix('=').unwrap_or(secret);
    body.len() == 43
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/_-".contains(&b))
}

/// A relay URL a link code may name: not too long, and http or https.
fn is_relay_url(url: &str) -> bool {
    url.len() <= MAX_RELAY_URL_LENGTH
        && ["https://", "http://"].iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
                && url.len() > scheme.len()
        })
}

/// The link code in `text`, or the reason it is refused. The node checks it again before
/// linking.
pub fn parse_link_code(text: &str, now: u64) -> Result<LinkQrPayload, &'static str> {
    const NOT_A_CODE: &str = tr_key!("Not a device link code.");
    let payload: LinkQrPayload = serde_json::from_str(text).map_err(|_| NOT_A_CODE)?;
    if !is_secret(&payload.secret)
        || !payload.relay_url.as_deref().is_none_or(is_relay_url)
        || payload.expires_at > MAX_EXPIRY
    {
        return Err(NOT_A_CODE);
    }
    if payload.expires_at <= now {
        return Err(tr_key!(
            "This link code has expired. Generate a new code on the other device."
        ));
    }
    Ok(payload)
}

pub struct DevicesView {
    devices: Vec<DeviceEntry>,
    own_node_id: Option<Pubkey>,
    loaded: bool,
    /// The device being removed.
    removing: Option<Pubkey>,
    error: Option<SharedString>,
    status: Option<SharedString>,
    /// A link code is being asked for.
    starting: bool,
    /// The link code shown in a dialog.
    code: Option<(Entity<LinkCode>, Subscription)>,
    /// The dialog that joins another device's identity.
    join: Option<(Entity<JoinDevice>, Subscription)>,
    /// The scanner for a link code is open.
    scan: Option<Subscription>,
    /// This device is linking with another one.
    linking: bool,
}

impl DevicesView {
    pub fn new() -> Self {
        Self {
            devices: Vec::new(),
            own_node_id: None,
            loaded: false,
            removing: None,
            error: None,
            status: None,
            starting: false,
            code: None,
            join: None,
            scan: None,
            linking: false,
        }
    }

    /// The page was opened: what was said on an earlier visit is gone, unless a link is
    /// in progress, and the devices are read again.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        if !self.linking {
            self.status = None;
            self.error = None;
        }
        self.reload(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let fetch = Node::global(cx).call(|state| async move {
            Ok((
                api::get_linked_devices(&state).await?,
                api::get_node_id(&state).await?,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((devices, own_node_id)) => {
                        this.devices = devices;
                        this.own_node_id = Some(own_node_id);
                    }
                    Err(e) => this.error = Some(tr!("Failed to load devices: {error}", error = e)),
                }
                this.loaded = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// Follow the node's progress in linking a device to this one, or this one to another.
    pub fn on_link_progress(
        &mut self,
        progress: LinkProgress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match progress {
            LinkProgress::Confirming => {
                self.hide_code(window, cx);
                self.error = None;
                self.status = Some(tr!(
                    "A device presented the link code. Compare the code in the dialog with \
                     the code on the new device."
                ));
            }
            LinkProgress::Declined => {
                self.status = None;
                self.error = Some(tr!(
                    "The link was declined. Generate a new code to link a device."
                ));
            }
            LinkProgress::Failed => {
                self.status = None;
                self.error = Some(tr!("The link failed. Generate a new code to try again."));
            }
            LinkProgress::BundleSent => {
                self.status = Some(tr!(
                    "Link bundle sent. The new device appears in this list after its first \
                     device sync."
                ));
            }
        }
        cx.notify();
    }

    /// The code that this device, joining another, is to show on the other device.
    pub fn on_link_code(&mut self, code: String, cx: &mut Context<Self>) {
        if self.linking {
            self.status = Some(tr!(
                "Confirm on your other device that it shows the code {code}.",
                code = code
            ));
            cx.notify();
        }
    }

    fn remove(&mut self, device: DeviceEntry, cx: &mut Context<Self>) {
        if self.removing.is_some() {
            return;
        }
        self.removing = Some(device.node_id.clone());
        self.error = None;
        let node_id = device.node_id.clone();
        let remove = Node::global(cx)
            .call(|state| async move { api::remove_linked_device(&state, node_id).await });
        cx.spawn(async move |this, cx| {
            let result = remove.await;
            let _ = this.update(cx, |this, cx| {
                this.removing = None;
                match result {
                    Ok(()) => {
                        this.status = Some(tr!(
                            "{name} was removed. The next time it connects to one of your \
                             devices, it asks whether to delete its data.",
                            name = device.device_name
                        ));
                        this.reload(cx);
                    }
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => this.error = Some(tr!("Failed to remove device: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask the node for a link code, which it does once the user confirms, and show it.
    fn start_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.starting || self.code.is_some() {
            return;
        }
        self.starting = true;
        self.error = None;
        let start =
            Node::global(cx).call(|state| async move { api::start_device_link(&state).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = start.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.starting = false;
                match result {
                    Ok(payload) => this.show_code(payload, window, cx),
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => this.error = Some(tr!("Failed to start link: {error}", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn show_code(&mut self, payload: LinkQrPayload, window: &mut Window, cx: &mut Context<Self>) {
        let code = cx.new(|cx| LinkCode::new(&payload, cx));
        let subscription =
            cx.subscribe_in(&code, window, |this, _, _: &LinkCodeExpired, window, cx| {
                this.cancel_code(window, cx)
            });
        self.code = Some((code.clone(), subscription));
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let (cancel, close) = (view.clone(), view.clone());
            dialog
                .title(tr!("Device link QR code"))
                .w(rems(20.).to_pixels(window.rem_size()))
                .child(code.clone())
                .footer(
                    Button::new("link-cancel")
                        .label(tr!("Cancel"))
                        .outline()
                        .on_click(move |_, window, cx| {
                            let _ = cancel.update(cx, |this, cx| this.cancel_code(window, cx));
                        }),
                )
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| this.cancel_code(window, cx));
                })
        });
    }

    /// Close the link code's dialog. A copied code is cleared from the clipboard.
    fn hide_code(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((code, _)) = self.code.take() else {
            return false;
        };
        if code.read(cx).copied {
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        }
        window.close_dialog(cx);
        cx.notify();
        true
    }

    /// Close the link code's dialog; the node no longer accepts the code.
    fn cancel_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hide_code(window, cx) {
            return;
        }
        let cancel =
            Node::global(cx).call(|state| async move { api::cancel_device_link(&state).await });
        cx.background_spawn(async move {
            if let Err(e) = cancel.await {
                log::warn!("cancelling the device link: {e}");
            }
        })
        .detach();
    }

    /// Scan the link code shown on the other device: a code read goes on to the
    /// confirmation, and one refused, or no scan, to the dialog that takes a pasted code.
    fn scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking || self.join.is_some() || self.scan.is_some() {
            return;
        }
        let scanner = cx.new(|cx| Scanner::new(tr!("Scan device link QR code"), cx));
        let events = cx.subscribe_in(
            &scanner,
            window,
            |this, _, event: &ScanEvent, window, cx| {
                this.scan = None;
                close_scanner(cx);
                match event {
                    ScanEvent::Scanned(text) => {
                        if parse_link_code(text, now_millis()).is_ok() {
                            haptics::success(cx);
                        }
                        if let Some(join) = this.open_join(window, cx) {
                            let text = text.clone();
                            join.update(cx, |join, cx| join.read(text, cx));
                        }
                    }
                    ScanEvent::Unavailable(_) => {
                        this.open_join(window, cx);
                    }
                    ScanEvent::Cancel => {}
                }
            },
        );
        self.scan = Some(events);
        show_scanner(scanner, cx);
    }

    /// Open the dialog that joins another device's identity, unless one is open.
    fn open_join(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<JoinDevice>> {
        if self.linking || self.join.is_some() {
            return None;
        }
        self.error = None;
        let join = cx.new(|cx| JoinDevice::new(window, cx));
        let subscription =
            cx.subscribe_in(&join, window, |this, _, event: &JoinEvent, window, cx| {
                this.join = None;
                window.close_dialog(cx);
                if let JoinEvent::Link(payload) = event {
                    this.link(payload.clone(), cx);
                }
                cx.notify();
            });
        self.join = Some((join.clone(), subscription));
        let view = cx.entity().downgrade();
        let content = join.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            let view = view.clone();
            dialog
                .title(tr!("Link with device"))
                .w(rems(27.5).to_pixels(window.rem_size()))
                .child(content.clone())
                .on_close(move |_, _, cx| {
                    let _ = view.update(cx, |this, _| this.join = None);
                })
        });
        Some(join)
    }

    /// Replace this device's identity with the one of the device that issued `payload`,
    /// once the user confirms the node's question; the app then starts again.
    fn link(&mut self, payload: LinkQrPayload, cx: &mut Context<Self>) {
        if self.linking {
            return;
        }
        if payload.expires_at <= now_millis() {
            self.error = Some(tr!(
                "The link code expired. Generate a new code on the other device."
            ));
            return;
        }
        self.linking = true;
        self.error = None;
        self.status = Some(tr!("Connecting to device..."));
        let link = Node::global(cx)
            .call(|state| async move { api::link_with_device(&state, payload).await });
        cx.spawn(async move |this, cx| {
            let result = link.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    // Every view holds the replaced identity.
                    Ok(()) => cx.restart(),
                    Err(e) => {
                        this.linking = false;
                        this.status = None;
                        if e.to_string() != "cancelled" {
                            this.error = Some(tr!("Link failed: {error}", error = e));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn device_row(&self, device: &DeviceEntry, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, mono, accent) = (
            theme.muted_foreground,
            theme.mono_font_family.clone(),
            theme.primary,
        );
        let own = self.own_node_id.as_ref() == Some(&device.node_id);
        let short: String = device.node_id.to_string().chars().take(12).collect();
        let removable = self.own_node_id.is_some() && !own;
        let removing = self.removing.as_ref() == Some(&device.node_id);
        let entry = device.clone();
        h_flex()
            .id(SharedString::from(format!("device-{}", device.node_id)))
            .test_support()
            .gap_3()
            .py_2()
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(device.device_name.clone()),
                            )
                            .when(own, |row| {
                                row.child(
                                    div()
                                        .id("this-device")
                                        .test_support()
                                        .text_xs()
                                        .text_color(accent)
                                        .child(tr!("This device")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .text_xs()
                            .text_color(muted)
                            .child(div().font_family(mono).child(format!("{short}...")))
                            .child("·")
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "device-added-{}",
                                        device.node_id
                                    )))
                                    .test_support()
                                    .tooltip(date_time_tooltip(device.added_at))
                                    .child(tr!(
                                        "Added {time}",
                                        time = time_ago(device.added_at, cx)
                                    )),
                            ),
                    ),
            )
            .when(removable, |row| {
                row.child(
                    Button::new(SharedString::from(format!(
                        "remove-device-{}",
                        device.node_id
                    )))
                    .label(if removing {
                        tr!("Removing...")
                    } else {
                        tr!("Remove")
                    })
                    .small()
                    .outline()
                    .disabled(self.removing.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(entry.clone(), cx))),
                )
            })
    }

    fn section(title: &str, cx: &App) -> gpui_kit::Div {
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
    }

    fn link_card(title: &str, description: &str, button: Button, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .flex_1()
            .min_w(rems(13.75))
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(description.to_string()),
            )
            .child(button)
    }

    #[cfg(test)]
    pub fn code(&self) -> Option<Entity<LinkCode>> {
        self.code.as_ref().map(|(code, _)| code.clone())
    }

    #[cfg(test)]
    pub fn join(&self) -> Option<Entity<JoinDevice>> {
        self.join.as_ref().map(|(join, _)| join.clone())
    }
}

impl Render for DevicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let list: AnyElement = if !self.loaded {
            div()
                .text_sm()
                .text_color(muted)
                .child(tr!("Loading..."))
                .into_any_element()
        } else if self.devices.is_empty() {
            div()
                .id("devices-empty")
                .test_support()
                .text_sm()
                .text_color(muted)
                .child(tr!("No linked devices yet."))
                .into_any_element()
        } else {
            let rows: Vec<_> = self
                .devices
                .iter()
                .map(|device| self.device_row(device, cx).into_any_element())
                .collect();
            v_flex().children(rows).into_any_element()
        };
        let enroll = Button::new("start-link")
            .label(tr!("Generate link code"))
            .primary()
            .disabled(self.linking || self.starting)
            .on_click(cx.listener(|this, _, window, cx| this.start_link(window, cx)));
        let can_scan = scanner::available(cx);
        let join = Button::new("join-device")
            .label(if self.linking {
                tr!("Linking...")
            } else if can_scan {
                tr!("Scan / Paste")
            } else {
                tr!("Paste link code")
            })
            .primary()
            .disabled(self.linking)
            .on_click(cx.listener(move |this, _, window, cx| {
                if can_scan {
                    this.scan(window, cx);
                } else {
                    this.open_join(window, cx);
                }
            }));
        let body = v_flex()
            .gap_4()
            .p_4()
            .when_some(self.error.clone(), |body, error| {
                body.child(
                    div()
                        .id("devices-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .when_some(self.status.clone(), |body, status| {
                body.child(
                    div()
                        .id("devices-status")
                        .test_support()
                        .text_sm()
                        .child(status),
                )
            })
            .child(Self::section(&tr!("Your Devices"), cx).child(list))
            .child(
                Self::section(&tr!("Link a Device"), cx)
                    .child(div().text_sm().text_color(muted).child(tr!(
                        "Share your identity across multiple devices. Your posts, follows, and \
                         messages will be available on all linked devices."
                    )))
                    .child(
                        h_flex()
                            .gap_3()
                            .flex_wrap()
                            .items_stretch()
                            .child(Self::link_card(
                                &tr!("Enroll a new device"),
                                &tr!(
                                    "Generate a QR code on this device, then scan it on the new \
                                     device. Both devices then show a 6-digit code; confirm on \
                                     this device only if the codes match. The new device receives \
                                     the master key of this identity and can post, interact, \
                                     message, and enroll further devices as you."
                                ),
                                enroll,
                                cx,
                            ))
                            .child(Self::link_card(
                                &tr!("Join from another device"),
                                &if can_scan {
                                    tr!("Scan or paste the link code shown on your existing \
                                         device. The identity and all data stored on this device \
                                         are replaced.")
                                } else {
                                    tr!("Paste the link code shown on your existing device. The \
                                         identity and all data stored on this device are replaced.")
                                },
                                join,
                                cx,
                            )),
                    ),
            );
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_2()
                    .p_3()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("devices-back")
                            .label(tr!("Back"))
                            .ghost()
                            .label_at_start(Size::Small)
                            .on_click(|_, _, cx| go_back(cx)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!("Linked Devices")),
                    ),
            )
            .child(
                div()
                    .id("devices-page")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

/// The link code ran out; its session is to be cancelled.
pub struct LinkCodeExpired;

/// The link code dialog's content: the code as a QR code, how long it is accepted, and a
/// button that copies it as text for a device without a camera.
pub struct LinkCode {
    text: String,
    matrix: Option<Arc<QrMatrix>>,
    expires_at: u64,
    now: u64,
    copied: bool,
    _countdown: Task<()>,
}

impl EventEmitter<LinkCodeExpired> for LinkCode {}

impl LinkCode {
    fn new(payload: &LinkQrPayload, cx: &mut Context<Self>) -> Self {
        let text = serde_json::to_string(payload).expect("a link code serializes");
        let countdown = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let expired = this.update(cx, |this, cx| {
                    this.now = now_millis();
                    cx.notify();
                    let expired = this.now >= this.expires_at;
                    if expired {
                        cx.emit(LinkCodeExpired);
                    }
                    expired
                });
                if expired.unwrap_or(true) {
                    break;
                }
            }
        });
        Self {
            matrix: QrMatrix::new(&text).map(Arc::new),
            text,
            expires_at: payload.expires_at,
            now: now_millis(),
            copied: false,
            _countdown: countdown,
        }
    }

    fn seconds_left(&self) -> u64 {
        self.expires_at.saturating_sub(self.now).div_ceil(1000)
    }

    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[cfg(test)]
    pub fn matrix(&self) -> Option<Arc<QrMatrix>> {
        self.matrix.clone()
    }
}

impl Render for LinkCode {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let code = match &self.matrix {
            Some(matrix) => code_element(matrix.clone(), cx).into_any_element(),
            None => div()
                .text_sm()
                .text_color(danger)
                .child(tr!("The link code is too long for a QR code."))
                .into_any_element(),
        };
        let seconds = self.seconds_left();
        v_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .text_color(muted)
                    .child(tr!("Scan with new device to pair")),
            )
            .child(code)
            .child(
                div()
                    .id("link-expiry")
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(tr_n!(
                        "This code expires in {n} second. Show it only to your own device: it \
                         transfers your identity keys.",
                        "This code expires in {n} seconds. Show it only to your own device: \
                         it transfers your identity keys.",
                        n = seconds
                    )),
            )
            .child(
                Button::new("copy-link-code")
                    .label(if self.copied {
                        tr!("Copied")
                    } else {
                        tr!("Copy code as text")
                    })
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.text.clone()));
                        this.copied = true;
                        cx.notify();
                    })),
            )
            .child(div().text_sm().text_color(muted).child(tr!(
                "For a device without a camera: paste the text there. The clipboard is \
                 cleared when this dialog closes."
            )))
    }
}

pub enum JoinEvent {
    Cancel,
    Link(LinkQrPayload),
}

/// The dialog that joins another device's identity: the pasted link code, then the
/// confirmation that the identity on this device is replaced.
pub struct JoinDevice {
    input: Entity<TextareaState>,
    error: Option<SharedString>,
    /// The code read, waiting for the confirmation.
    pending: Option<LinkQrPayload>,
    /// The identity on this device has a profile and its recovery phrase is not backed
    /// up, so replacing it loses it; the user is to acknowledge that.
    unrecoverable: bool,
    acknowledged: bool,
    checking: bool,
    _subscription: Subscription,
}

impl EventEmitter<JoinEvent> for JoinDevice {}

impl JoinDevice {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 8)
                .placeholder(tr!("JSON with node_id, secret, relay_url, expires_at"))
        });
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        Self {
            input,
            error: None,
            pending: None,
            unrecoverable: true,
            acknowledged: false,
            checking: false,
            _subscription: subscription,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    /// Check the link code `text`, then ask for the confirmation; a code refused is
    /// reported above the input.
    fn read(&mut self, text: String, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        let payload = match parse_link_code(&text, now_millis()) {
            Ok(payload) => payload,
            Err(reason) => {
                self.error = Some(crate::translate::text(reason));
                cx.notify();
                return;
            }
        };
        self.error = None;
        self.checking = true;
        let check = Node::global(cx).call(|state| async move {
            let backed_up = api::is_seed_phrase_backed_up(&state).await?;
            let profile = api::get_my_profile(&state).await?;
            Ok(!backed_up && profile.is_some())
        });
        cx.spawn(async move |this, cx| {
            let unrecoverable = check.await.unwrap_or(true);
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                this.unrecoverable = unrecoverable;
                this.acknowledged = false;
                this.pending = Some(payload);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn paste_step(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let empty = self.text(cx).is_empty();
        v_flex()
            .gap_3()
            .when_some(self.error.clone(), |step, error| {
                step.child(
                    div()
                        .id("join-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("Paste the link code from your other device:")),
            )
            .child(Textarea::new(&self.input))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("join-cancel")
                            .label(tr!("Cancel"))
                            .outline()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(JoinEvent::Cancel))),
                    )
                    .child(
                        Button::new("join-continue")
                            .label(tr!("Continue"))
                            .primary()
                            .disabled(empty || self.checking)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let text = this.text(cx);
                                this.read(text, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn confirm_step(&self, payload: &LinkQrPayload, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (warning, mono) = (theme.warning, theme.mono_font_family.clone());
        let blocked = self.unrecoverable && !self.acknowledged;
        let payload = payload.clone();
        v_flex()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .id("join-target")
                    .test_support()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .child(tr!("Linking replaces the identity on this device with the identity of the device with Node ID"))
                            .child(div().font_family(mono).child(short_id(&payload.node_id).to_string())),
                    ),
            )
            .child(tr!("The keys, posts, messages and follows stored on this device are deleted."))
            .when(self.unrecoverable, |step| {
                step.child(
                    div()
                        .id("join-warning")
                        .test_support()
                        .text_color(warning)
                        .child(tr!(
                            "The recovery phrase of the current identity is not marked as backed \
                             up. Without it, the current identity cannot be restored after \
                             linking."
                        )),
                )
                .child(
                    Checkbox::new("join-acknowledge")
                        .label(tr!("I understand that the current identity will be lost."))
                        .checked(self.acknowledged)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.acknowledged = *checked;
                            cx.notify();
                        })),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("join-cancel")
                            .label(tr!("Cancel"))
                            .outline()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(JoinEvent::Cancel))),
                    )
                    .child(
                        Button::new("join-confirm")
                            .label(tr!("Replace identity"))
                            .danger()
                            .disabled(blocked)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !(this.unrecoverable && !this.acknowledged) {
                                    cx.emit(JoinEvent::Link(payload.clone()));
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub fn input(&self) -> &Entity<TextareaState> {
        &self.input
    }
}

impl Render for JoinDevice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.pending.clone() {
            Some(payload) => self.confirm_step(&payload, cx),
            None => self.paste_step(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{click, open, reveal, shows};
    use crate::test_node::{TestNode, wait_until};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, TestAppContext};
    use protocol::test_util::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn code_text(node_id: &str, secret: &str, relay_url: &str, expires_at: &str) -> String {
        format!(
            r#"{{"node_id":"{node_id}","secret":"{secret}","relay_url":{relay_url},"expires_at":{expires_at}}}"#
        )
    }

    #[test]
    fn pasted_link_codes_are_checked() {
        let node_id = iroh::SecretKey::generate().public().to_string();
        let secret = "A".repeat(43);
        let now = 1_000;
        let ok = |text: String| parse_link_code(&text, now);
        let payload = ok(code_text(&node_id, &secret, "null", "2000")).expect("a code");
        assert_eq!(
            (
                payload.node_id.to_string(),
                payload.relay_url,
                payload.expires_at
            ),
            (node_id.clone(), None, 2000)
        );
        let relay = r#""https://relay.example/""#;
        assert!(ok(code_text(&node_id, &format!("{secret}="), relay, "2000")).is_ok());
        assert!(
            ok(code_text(
                &node_id,
                &"-_+/".repeat(11)[..43],
                "null",
                "2000"
            ))
            .is_ok()
        );
        let missing_relay =
            format!(r#"{{"node_id":"{node_id}","secret":"{secret}","expires_at":2000}}"#);
        assert!(ok(missing_relay).is_ok());

        let refused = [
            "not json".to_string(),
            code_text("abc", &secret, "null", "2000"),
            code_text(&node_id, &"A".repeat(42), "null", "2000"),
            code_text(&node_id, &format!("{}*", "A".repeat(42)), "null", "2000"),
            code_text(&node_id, &secret, r#""ftp://relay.example""#, "2000"),
            code_text(&node_id, &secret, r#""https://""#, "2000"),
            code_text(
                &node_id,
                &secret,
                &format!(r#""https://{}""#, "a".repeat(2048)),
                "2000",
            ),
            code_text(&node_id, &secret, "null", "2000.5"),
            code_text(&node_id, &secret, "null", &(MAX_EXPIRY + 1).to_string()),
        ];
        for text in refused {
            assert_eq!(
                ok(text.clone()).err(),
                Some("Not a device link code."),
                "{text}"
            );
        }
        assert_eq!(
            ok(code_text(&node_id, &secret, "null", "1000")).err(),
            Some("This link code has expired. Generate a new code on the other device.")
        );
    }

    fn open_devices(
        cx: &mut TestAppContext,
        node: &mut TestNode,
    ) -> (AnyWindowHandle, Entity<DevicesView>) {
        let (window, app) = open(cx, node.take_events());
        let view = app.read_with(cx, |app, _| app.devices().clone());
        click(window, "nav-preferences", cx);
        reveal(window, "preferences-page", "manage-devices", cx);
        click(window, "manage-devices", cx);
        wait_until(cx, |cx| view.read_with(cx, |view, _| view.loaded));
        (window, view)
    }

    /// The page's status line, or its error line with `error`.
    fn line(view: &Entity<DevicesView>, cx: &mut TestAppContext, error: bool) -> String {
        view.read_with(cx, |view, _| {
            if error { &view.error } else { &view.status }
                .as_ref()
                .map(|line| line.to_string())
                .unwrap_or_default()
        })
    }

    fn disabled(window: AnyWindowHandle, id: &'static str, cx: &mut TestAppContext) -> bool {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).disabled() == Some(true)
        })
        .expect("app window")
    }

    #[gpui_kit::test]
    fn a_new_device_is_enrolled_with_a_link_code_and_removed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Ana");
        let mut peer = TestNode::start_peer();
        peer.accept_questions();
        node.introduce(&peer);
        let (window, view) = open_devices(cx, &mut node);
        assert!(shows(window, &format!("device-{}", node.node_id()), cx));
        assert!(shows(window, "this-device", cx));
        assert!(!shows(
            window,
            &format!("remove-device-{}", node.node_id()),
            cx
        ));

        // Declining the node's question shows no code.
        click(window, "start-link", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_until(cx, |cx| view.read_with(cx, |view, _| !view.starting));
        assert!(view.read_with(cx, |view, _| view.code().is_none()));

        click(window, "start-link", cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Show link code");
        wait_until(cx, |cx| shows(window, "link-expiry", cx));
        let code = view.read_with(cx, |view, _| view.code()).expect("the code");
        let (text, matrix) = code.read_with(cx, |code, _| (code.text().to_string(), code.matrix()));
        assert_eq!(crate::qr::tests::decode(&matrix.expect("a QR code")), text);
        let payload = parse_link_code(&text, now_millis()).expect("a valid code");
        assert_eq!(payload.node_id, node.node_id());
        click(window, "copy-link-code", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(text)
        );

        // The new device presents the code; the dialog closes, the clipboard is cleared,
        // and the user compares the link codes.
        let joined =
            peer.begin(move |state| async move { api::link_with_device(&state, payload).await });
        wait_until(cx, |cx| cx.has_pending_prompt());
        assert!(view.read_with(cx, |view, _| view.code().is_none()));
        assert!(!shows(window, "link-expiry", cx));
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(clipboard.unwrap_or_default(), "");
        assert!(line(&view, cx, false).starts_with("A device presented the link code."));
        cx.simulate_prompt_answer("Link device");
        wait_until(cx, |cx| {
            line(&view, cx, false).starts_with("Link bundle sent.")
        });
        peer.finish(joined).expect("the peer joined");
        let pubkey = peer.run(|state| async move { api::get_pubkey(&state).await });
        assert_eq!(pubkey, node.pubkey());

        // The new device is listed after its first device sync.
        node.introduce(&peer);
        peer.run(|state| async move { api::force_device_sync(&state).await });
        let added = peer.node_id();
        wait_until(cx, |cx| shows(window, &format!("device-{added}"), cx));

        let remove = format!("remove-device-{added}");
        click(window, &remove, cx);
        wait_until(cx, |cx| cx.has_pending_prompt());
        cx.simulate_prompt_answer("Remove device");
        wait_until(cx, |cx| !shows(window, &format!("device-{added}"), cx));
        assert!(line(&view, cx, false).contains("was removed."));
        assert!(line(&view, cx, true).is_empty());
    }

    #[gpui_kit::test]
    fn a_scanned_link_code_goes_to_the_confirmation_and_a_refused_one_to_pasting(
        cx: &mut TestAppContext,
    ) {
        use crate::scanner::tests::{code_frame, test_camera};
        use crate::scanner::{Feed, Unavailable};
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Ana");
        let mut peer = TestNode::start_peer();
        peer.accept_questions();
        let payload = peer.run(|state| async move { api::start_device_link(&state).await });
        let (camera, camera_sender) = test_camera(None);
        cx.update(|cx| cx.set_global(camera));
        let (window, view) = open_devices(cx, &mut node);
        let scan = |text: &str, cx: &mut TestAppContext| {
            click(window, "join-device", cx);
            wait_until(cx, |cx| shows(window, "scanner", cx));
            let frame = code_frame(text, 4, (500, 100));
            let sender = camera_sender.borrow().clone().expect("the camera started");
            sender.send_replace(Some(Feed::Frame(Arc::new(frame))));
            wait_until(cx, |cx| !shows(window, "scanner", cx));
            assert!(sender.is_closed());
        };
        let close = |cx: &mut TestAppContext| {
            click(window, "join-cancel", cx);
            wait_until(cx, |cx| view.read_with(cx, |view, _| view.join().is_none()));
        };

        scan("not a code", cx);
        wait_until(cx, |cx| shows(window, "join-error", cx));
        let join = view
            .read_with(cx, |view, _| view.join())
            .expect("the dialog");
        assert!(join.read_with(cx, |join, cx| join.text(cx).is_empty()));
        close(cx);

        scan(&serde_json::to_string(&payload).expect("json"), cx);
        wait_until(cx, |cx| shows(window, "join-target", cx));
        close(cx);

        // Cancel leaves the page as it was.
        click(window, "join-device", cx);
        wait_until(cx, |cx| shows(window, "scanner", cx));
        click(window, "scanner-cancel", cx);
        wait_until(cx, |cx| !shows(window, "scanner", cx));
        assert!(view.read_with(cx, |view, _| view.join().is_none()));

        // Without a scan, the code is pasted.
        cx.update(|cx| cx.set_global(test_camera(Some(Unavailable::Denied)).0));
        click(window, "join-device", cx);
        wait_until(cx, |cx| shows(window, "join-continue", cx));
        assert!(!shows(window, "join-error", cx));
    }

    #[gpui_kit::test]
    fn this_device_joins_another_devices_identity(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut node = TestNode::start(cx);
        node.set_profile("Ana");
        let mut peer = TestNode::start_peer();
        peer.set_profile("Bea");
        peer.accept_questions();
        node.introduce(&peer);
        let payload = peer.run(|state| async move { api::start_device_link(&state).await });
        let restarted = Rc::new(Cell::new(false));
        let _restart = cx.update(|cx| {
            let restarted = restarted.clone();
            cx.on_app_restart(move |_| restarted.set(true))
        });
        let (window, view) = open_devices(cx, &mut node);

        click(window, "join-device", cx);
        wait_until(cx, |cx| shows(window, "join-continue", cx));
        let join = view
            .read_with(cx, |view, _| view.join())
            .expect("the dialog");
        let input = join.read_with(cx, |join, _| join.input().clone());
        let paste = |text: String, cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, cx| {
                input.update(cx, |input, cx| input.set_value(text, window, cx))
            })
            .expect("app window");
            cx.run_until_parked();
        };
        assert!(disabled(window, "join-continue", cx));
        paste("not a code".into(), cx);
        click(window, "join-continue", cx);
        assert!(shows(window, "join-error", cx));

        paste(serde_json::to_string(&payload).expect("json"), cx);
        click(window, "join-continue", cx);
        // The identity here has a profile and no backed up phrase: losing it is to be
        // acknowledged.
        wait_until(cx, |cx| shows(window, "join-warning", cx));
        assert!(disabled(window, "join-confirm", cx));
        click(window, "join-acknowledge", cx);
        assert!(!disabled(window, "join-confirm", cx));
        click(window, "join-confirm", cx);
        assert!(view.read_with(cx, |view, _| view.join().is_none()));
        assert!(!shows(window, "join-confirm", cx));

        wait_until(cx, |cx| cx.has_pending_prompt());
        assert_eq!(line(&view, cx, false), "Connecting to device...");
        cx.simulate_prompt_answer("Replace identity");
        wait_until(cx, |_| restarted.get());
        let pubkey = node.run(|state| async move { api::get_pubkey(&state).await });
        assert_eq!(pubkey, peer.pubkey());
    }

    /// At phone width, a linked device's age stays left of its Remove button and inside
    /// its row.
    #[gpui_kit::test]
    fn a_narrow_device_row_keeps_its_age_beside_the_remove_button(cx: &mut TestAppContext) {
        use gpui_kit::{AppContext, Bounds, Point, WindowBounds, WindowOptions, px, size};
        cx.update(gpui_kit::init);
        let (own, other) = (pk("a"), pk("b"));
        let opening = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(360.), px(800.)),
                })),
                ..Default::default()
            };
            let devices = [(&own, "Laptop"), (&other, "Phone")]
                .map(|(node_id, name)| DeviceEntry {
                    node_id: node_id.clone(),
                    device_name: name.into(),
                    added_at: now_millis() - 59 * 60_000 - 30_000,
                })
                .to_vec();
            gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|_| {
                    let mut view = DevicesView::new();
                    view.devices = devices;
                    view.own_node_id = Some(own.clone());
                    view.loaded = true;
                    view
                })
            })
        });
        let window = crate::opened(opening, cx).0;
        cx.run_until_parked();
        let [row, added, remove] = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                [
                    format!("device-{other}"),
                    format!("device-added-{other}"),
                    format!("remove-device-{other}"),
                ]
                .map(|id| window.find(SharedString::from(id)).bounds())
            })
            .expect("test window");
        assert!(added.right() <= remove.left(), "{added:?}, {remove:?}");
        assert!(
            added.bottom() <= row.bottom() && added.left() >= row.left(),
            "{added:?} in {row:?}"
        );
    }
}

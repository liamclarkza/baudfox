//! Sends files, or receives them.

use std::path::PathBuf;

use baudfox_core::settings::{Choice as _, LineEnding, TextEncoding, TextPacing};
use baudfox_core::transfer::{TransferOptions, TransferProtocol};
use baudfox_session::{Direction, Session, TransferRequest, byte_count};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    Context, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::icons::Symbol;
use crate::sheets::{choose_paths, folder_row};
use crate::theme::{RADIUS_SM, TEXT_BODY, TEXT_LABEL, mono, palette};
use crate::widgets::{
    FormRow, FormSection, Picker, Segmented, Sheet, SheetFooter, SheetHeader, Tone, button, card, confirm_sheet,
    disable, form, ghost_button, hairline, icon_button, note, primary_button, sheet_height, switch_row,
};
use crate::workspace::Workspace;

pub struct TransferSheet {
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    direction: Direction,
    protocol: TransferProtocol,
    options: TransferOptions,
    files: Vec<(PathBuf, u64)>,
    _follow: Subscription,
}

impl TransferSheet {
    pub fn new(
        workspace: Entity<Workspace>,
        session: Entity<Session>,
        direction: Direction,
        files: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let protocols = workspace.read(cx).last_protocols();
        let mut this = Self {
            protocol: if direction == Direction::Sent { protocols.0 } else { protocols.1 },
            options: session.read(cx).transfer_options().clone(),
            _follow: cx.observe(&session, |_, _, cx| cx.notify()),
            workspace,
            session,
            direction,
            files: Vec::new(),
        };
        this.add_files(files);
        this
    }

    fn add_files(&mut self, files: Vec<PathBuf>) {
        for file in files {
            // Only files can be sent. Anything else would be refused later, when the sheet is gone.
            let size = std::fs::metadata(&file).ok().filter(std::fs::Metadata::is_file).map(|data| data.len());
            if let Some(size) = size
                && !self.files.iter().any(|(listed, _)| *listed == file)
            {
                self.files.push((file, size));
            }
        }
    }

    fn can_start(&self, cx: &Context<Self>) -> bool {
        self.session.read(cx).is_open() && (self.direction == Direction::Received || !self.files.is_empty())
    }

    fn options(&self, cx: &Context<Self>) -> Option<FormSection> {
        let options = &self.options;
        /// Keeps a changed option.
        macro_rules! set {
            ($($field:ident).+) => {
                cx.listener(|this, value, _, cx| {
                    this.options.$($field).+ = *value;
                    cx.notify();
                })
            };
        }
        let sending = self.direction == Direction::Sent;
        Some(match self.protocol {
            TransferProtocol::Xmodem if sending => FormSection::new()
                .title("XMODEM options")
                .child(switch_row("xmodem-1k", "1K blocks (XMODEM-1K)", options.xmodem_1k, set!(xmodem_1k)))
                // It is about 1K blocks only.
                .children(options.xmodem_1k.then(|| {
                    switch_row(
                        "reduce-padding",
                        "Finish with 128-byte blocks",
                        options.xmodem_reduce_padding,
                        set!(xmodem_reduce_padding),
                    )
                    .detail("Less padding at the end of the file")
                })),
            TransferProtocol::Xmodem => FormSection::new()
                .title("XMODEM options")
                .child(
                    FormRow::new("Error detection").child(
                        Segmented::new(
                            "xmodem-check",
                            [(true, "CRC-16".into()), (false, "Checksum".into())],
                            options.xmodem_crc,
                        )
                        .label("Error detection")
                        .on_change(set!(xmodem_crc)),
                    ),
                )
                .child(
                    switch_row(
                        "trim-padding",
                        "Remove trailing padding",
                        options.xmodem_trim_padding,
                        set!(xmodem_trim_padding),
                    )
                    .detail("Strips 0x1A bytes from the end of the file"),
                ),
            TransferProtocol::Ymodem if sending => FormSection::new()
                .title("YMODEM options")
                .child(switch_row("ymodem-1k", "1K blocks", options.ymodem_1k, set!(ymodem_1k)))
                .child(
                    switch_row(
                        "simple-header",
                        "Simplified header",
                        options.ymodem_simplified_header,
                        set!(ymodem_simplified_header),
                    )
                    .detail("Name and size only, as HyperTerminal sends it"),
                ),
            TransferProtocol::Text => FormSection::new()
                .title("Text options")
                .child(
                    FormRow::new("Line endings").child(
                        Segmented::<LineEnding>::choices("text-ending", options.text.line_ending)
                            .label("Line endings")
                            .on_change(set!(text.line_ending)),
                    ),
                )
                .child(
                    FormRow::new("Pacing").child(
                        Segmented::<TextPacing>::choices("text-pacing", options.text.pacing)
                            .label("Pacing")
                            .on_change(set!(text.pacing)),
                    ),
                )
                .child(
                    FormRow::new("Encoding").child(
                        Picker::<TextEncoding>::choices("text-encoding", options.text.encoding)
                            .on_change(set!(text.encoding)),
                    ),
                ),
            _ => return None,
        })
    }

    fn files(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = palette(cx);
        let add = ghost_button("add-files", "Add…", cx).mr(px(-6.)).on_click(cx.listener(|_, _, window, cx| {
            let this = cx.weak_entity();
            let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: None };
            choose_paths(
                options,
                move |paths, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.add_files(paths);
                        cx.notify();
                    });
                },
                window,
                cx,
            );
        }));
        let row = || h_flex().w_full().min_h(px(40.)).gap(px(8.)).px(px(12.));
        let mut list = card(cx).rounded(RADIUS_SM).flex().flex_col();
        if self.files.is_empty() {
            list = list.child(
                row()
                    .text_size(TEXT_LABEL)
                    .text_color(palette.muted)
                    .child("Choose a file, or drop files on the terminal."),
            );
        }
        for (index, (file, size)) in self.files.iter().enumerate() {
            if index > 0 {
                list = list.child(hairline(cx));
            }
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let remove = icon_button(("remove-file", index), Symbol::Close, cx).tooltip("Remove").mr(px(-7.)).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.files.remove(index);
                    cx.notify();
                }),
            );
            list = list.child(
                row()
                    .child(Symbol::File.icon().text_color(palette.muted))
                    .child(div().flex_1().min_w_0().truncate().text_ellipsis_middle().text_size(TEXT_BODY).child(name))
                    .child(
                        div()
                            .flex_none()
                            .font_family(mono(cx))
                            .text_size(TEXT_LABEL)
                            .text_color(palette.muted)
                            .child(byte_count(*size)),
                    )
                    .child(remove),
            );
        }
        let only_first = self.files.len() > 1 && !self.protocol.allows_multiple_files();
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    // The button is taller than the title, which is what keeps its distance to the list.
                    .h(px(18.))
                    .justify_between()
                    .child(
                        div()
                            .px(px(2.))
                            .text_size(TEXT_BODY)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.fg1)
                            .child("Files"),
                    )
                    .child(add),
            )
            .child(list)
            .children(only_first.then(|| {
                let text = format!("{} carries one file. Only the first will be sent.", self.protocol.label());
                note(text, Tone::Bad, cx).px(px(2.))
            }))
    }
}

impl Sheet for TransferSheet {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_start(cx) {
            return false;
        }
        let request = if self.direction == Direction::Sent {
            let count = if self.protocol.allows_multiple_files() { self.files.len() } else { 1 };
            TransferRequest::Send(self.files.iter().take(count).map(|(path, _)| path.clone()).collect())
        } else {
            TransferRequest::Receive { folder: self.workspace.read(cx).preferences().receive_folder_or_default() }
        };
        let (protocol, options, direction) = (self.protocol, self.options.clone(), self.direction);
        self.workspace.update(cx, |workspace, _| workspace.remember_protocol(direction, protocol));
        self.session.update(cx, |session, cx| {
            session.start_transfer(protocol, request, options);
            cx.notify();
        });
        true
    }
}

impl Render for TransferSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sending = self.direction == Direction::Sent;
        let protocols = TransferProtocol::ALL
            .iter()
            .filter(|protocol| sending || protocol.can_receive())
            .map(|protocol| (*protocol, SharedString::from(protocol.label())));
        let protocol = FormSection::new().footer(self.protocol.description()).child(FormRow::new("Protocol").child(
            Picker::new("protocol", protocols, self.protocol).on_change(cx.listener(|this, protocol, _, cx| {
                this.protocol = *protocol;
                cx.notify();
            })),
        ));
        let body = form().child(protocol).children(self.options(cx));
        let body = if sending {
            body.child(self.files(cx))
        } else {
            let workspace = self.workspace.clone();
            let folder = self.workspace.read(cx).preferences().receive_folder_or_default();
            body.child(FormSection::new().footer("Existing files are never overwritten.").child(folder_row(
                "receive-folder",
                "Save to",
                &folder,
                move |folder, cx| {
                    workspace.update(cx, |workspace, cx| {
                        workspace.update_preferences(|preferences| preferences.receive_folder = Some(folder), cx);
                    });
                },
                cx,
            )))
        };
        let footer = SheetFooter::new();
        let footer = if self.session.read(cx).is_open() {
            footer
        } else {
            footer.leading(note("Connect to the device first", Tone::Bad, cx))
        };
        let start = primary_button("start", if sending { "Send" } else { "Start Receiving" });
        v_flex()
            .max_h(sheet_height(px(700.), window))
            .child(
                SheetHeader::new(if sending { "Send Files" } else { "Receive Files" })
                    .subtitle(self.session.read(cx).name()),
            )
            .child(div().id("transfer-body").min_h_0().overflow_y_scroll().child(body))
            .child(
                footer
                    .child(button("cancel", "Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(disable(start, !self.can_start(cx), cx).on_click(confirm_sheet(cx))),
            )
    }
}

//! The card over the terminal that shows a file transfer, and for a moment how it ended.

use baudfox_core::transfer::TransferProtocol;
use baudfox_session::{Direction, Outcome, Session, Transfer, byte_count};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{App, Div, Entity, FontWeight, ParentElement as _, Styled as _, div, px};

use crate::icons::Symbol;
use crate::theme::{TEXT_BODY, TEXT_CAPTION, palette};
use crate::widgets::{button, floating, icon_button};

pub fn transfer_card(session: &Entity<Session>, transfer: &Transfer, cx: &App) -> Div {
    let palette = palette(cx);
    let sending = transfer.direction == Direction::Sent;
    let label = baudfox_core::settings::Choice::label(transfer.protocol);
    let (symbol, color, title, detail) = match &transfer.outcome {
        None => {
            let symbol = if sending { Symbol::SendFile } else { Symbol::ReceiveFile };
            (symbol, palette.accent, transfer.title(), now(transfer))
        }
        Some(Outcome::Succeeded(text)) => {
            let title = format!("{} · {label}", if sending { "Sent" } else { "Received" });
            (Symbol::Done, palette.ok, title, text.clone())
        }
        Some(Outcome::Failed(text)) => {
            let title = format!("{} failed · {label}", if sending { "Sending" } else { "Receiving" });
            (Symbol::Failed, palette.warn, title, text.clone())
        }
    };
    let this = session.clone();
    let act = if transfer.is_running() {
        button("cancel-transfer", "Cancel").on_click(move |_, _, cx| this.read(cx).cancel_transfer())
    } else {
        // The cross, not the square that appears behind it, is as far from the edge as the rest.
        icon_button("dismiss-transfer", Symbol::Close, cx).tooltip("Dismiss").mr(px(-7.)).on_click(move |_, _, cx| {
            this.update(cx, |session, cx| {
                session.dismiss_transfer();
                cx.notify();
            });
        })
    };
    let show = transfer.saved.first().cloned().map(|file| {
        button("show-received", "Show")
            .tooltip("Show the received files")
            .on_click(move |_, _, cx| cx.reveal_path(&file))
    });
    let head = h_flex()
        .gap(px(10.))
        .child(symbol.sized(18.).text_color(color).flex_none())
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(TEXT_CAPTION).text_color(palette.muted).line_clamp(3).child(detail)),
        )
        .children(show)
        .child(act);
    // With the card's edge, 14 points at the sides; less above and below, where a line of text has some of its own.
    let card = floating(cx).flex().flex_col().gap(px(10.)).w(px(440.)).max_w_full().px(px(13.)).py(px(10.)).child(head);
    if transfer.is_running() { card.child(progress(transfer, cx)) } else { card }
}

/// "fw.bin (2 of 3), waiting for the receiver".
fn now(transfer: &Transfer) -> String {
    let progress = &transfer.progress;
    let mut parts = Vec::new();
    if !progress.file_name.is_empty() {
        parts.push(if progress.file_count > 1 {
            format!("{} ({} of {})", progress.file_name, progress.file_index + 1, progress.file_count)
        } else {
            progress.file_name.clone()
        });
    }
    if !progress.status.is_empty() {
        parts.push(progress.status.to_owned());
    }
    parts.join(" · ")
}

fn progress(transfer: &Transfer, cx: &App) -> Div {
    let palette = palette(cx);
    let progress = &transfer.progress;
    let done = if transfer.protocol == TransferProtocol::Text {
        match progress.total {
            Some(total) => format!("{} of {total} lines", progress.bytes),
            None => format!("{} lines", progress.bytes),
        }
    } else {
        match progress.total {
            Some(total) => format!("{} of {}", byte_count(progress.bytes), byte_count(total)),
            None => byte_count(progress.bytes),
        }
    };
    let bar = Progress::new("transfer-progress").h(px(4.)).accessibility_label("Transfer progress");
    let bar = match progress.fraction() {
        Some(fraction) => bar.value(fraction as f32 * 100.),
        None => bar.loading(true),
    };
    let retries = (progress.errors > 0).then(|| {
        let word = if progress.errors == 1 { "retry" } else { "retries" };
        div().text_color(palette.warn).child(format!("{} {word}", progress.errors))
    });
    v_flex().gap(px(6.)).child(bar).child(
        h_flex()
            .gap(px(12.))
            .text_size(TEXT_CAPTION)
            .text_color(palette.muted)
            .child(done)
            .child(div().flex_1())
            .children(retries)
            .children(transfer.speed().map(|speed| div().child(speed))),
    )
}

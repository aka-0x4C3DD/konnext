use iced::widget::{checkbox, column, row, scrollable, text};
use iced::{Alignment, Element, Fill};
use konnext_core::shelf::TransferStatus;

use crate::state::{KonnextApp, Message};
use crate::theme::ThemeTokens;
use crate::views::{
    action_pair, badge, card, page_header, primary_btn, secondary_btn, section_card, settings_row,
};

pub fn view(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let header = page_header(
        tokens,
        "File Sharing",
        "Parallel BLAKE3-verified QUIC transfers, File Shelf staging, and sandboxed receive folder.",
    );

    let offer_card = view_pending_offers(app, tokens);
    let shelf_card = view_shelf(app, tokens);
    let transfer_card = view_transfers(app, tokens);
    let sync_action = (!app.phase2.drive.folders.is_empty() && app.active_peer().is_some())
        .then_some(Message::DriveSyncNow);
    let receive_card = section_card(
        tokens,
        Some("Receive & Sync"),
        vec![
            settings_row(
                tokens,
                "Receive Folder",
                app.config.receive_dir.display().to_string(),
                secondary_btn(
                    tokens,
                    "Change Folder…",
                    Some(Message::PickReceiveFolderRequested),
                ),
            ),
            settings_row(
                tokens,
                "Two-way Peer Sync",
                "Exchange version-vector manifests and BLAKE3 deltas with the active connected peer.",
                primary_btn(tokens, "Sync Shared Folders", sync_action),
            ),
        ],
    );
    let drive_section =
        crate::views::drive_panel::view_inline(tokens, &app.phase2.drive).map(Message::Drive);

    scrollable(
        column![
            header,
            offer_card,
            shelf_card,
            transfer_card,
            receive_card,
            drive_section
        ]
        .spacing(14),
    )
    .height(Fill)
    .into()
}

fn view_pending_offers(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let Some(offer) = app.shelf.pending_offers.first() else {
        return iced::widget::Space::new().height(0).into();
    };
    let tid = offer.transfer_id;
    let first_name = offer
        .files
        .first()
        .map_or("files", |f| f.relative_path.as_str());
    let actions = action_pair(
        tokens,
        primary_btn(tokens, "Accept", Some(Message::RespondFileOffer(tid, true))),
        secondary_btn(
            tokens,
            "Decline",
            Some(Message::RespondFileOffer(tid, false)),
        ),
    );
    card(
        tokens,
        column![
            text(format!(
                "Incoming file from {}: {} ({} bytes)",
                offer.from_name, first_name, offer.total_bytes
            ))
            .size(15),
            checkbox(app.offer_always_auto_accept)
                .label("Always auto-accept from this device (<= 2 GiB)")
                .on_toggle(Message::ToggleOfferAutoAccept),
            actions,
        ]
        .spacing(8),
    )
}

fn view_shelf(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let staged_rows: Vec<Element<'_, Message>> = if app.shelf.staged.is_empty() {
        vec![
            text("File Shelf is empty. Drag files onto the window or click Add Files…")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        ]
    } else {
        app.shelf
            .staged
            .iter()
            .map(|item| {
                let p = item.path.clone();
                row![
                    text(format!("{} ({} B)", item.file_name, item.size))
                        .size(13)
                        .width(Fill),
                    secondary_btn(tokens, "Remove", Some(Message::RemoveShelfItem(p))),
                ]
                .align_y(Alignment::Center)
                .into()
            })
            .collect()
    };

    let send_btn = if !app.shelf.staged.is_empty() && app.active_peer().is_some() {
        Some(Message::SendShelfToPeer)
    } else {
        None
    };

    card(
        tokens,
        column![
            row![
                text("File Shelf").size(15),
                iced::widget::Space::new().width(Fill),
                secondary_btn(tokens, "Add Files…", Some(Message::PickFilesRequested)),
                secondary_btn(tokens, "Clear", Some(Message::ClearShelf)),
                primary_btn(tokens, "Send to Active Peer", send_btn),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            column(staged_rows).spacing(6),
        ]
        .spacing(10),
    )
}

fn view_transfers(app: &KonnextApp, tokens: ThemeTokens) -> Element<'_, Message> {
    let rows: Vec<Element<'_, Message>> = if app.transfers.is_empty() {
        vec![
            text("No file transfers yet.")
                .size(13)
                .color(tokens.text_muted)
                .into(),
        ]
    } else {
        app.transfers
            .iter()
            .map(|t| {
                let status_badge = match &t.status {
                    TransferStatus::PendingApproval => badge(tokens, "Waiting", tokens.warning),
                    TransferStatus::InProgress => badge(tokens, "Transferring", tokens.accent),
                    TransferStatus::Completed(_) => {
                        badge(tokens, "BLAKE3 Verified", tokens.success)
                    }
                    TransferStatus::Declined => badge(tokens, "Declined", tokens.text_muted),
                    TransferStatus::Failed(_) => badge(tokens, "Failed", tokens.danger),
                };
                row![
                    text(t.file_name.as_str()).size(13).width(Fill),
                    status_badge,
                ]
                .align_y(Alignment::Center)
                .into()
            })
            .collect()
    };
    card(
        tokens,
        column![text("Recent Transfers").size(15), column(rows).spacing(6)].spacing(8),
    )
}

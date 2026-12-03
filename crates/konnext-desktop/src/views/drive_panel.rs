//! Konnext Drive & Shared Folders panel (File Sharing › Drive).
//!
//! Pure view over a plain data model: no `crate::state` dependency, the integrator maps
//! [`DriveMsg`] into the app message type.

use iced::widget::{
    Space, button, column, container, progress_bar, row, scrollable, text, toggler,
};
use iced::{Alignment, Background, Border, Color, Element, Fill, Theme};
use konnext_proto::drive::{DriveConflictNotice, MAX_SHARED_FOLDERS};
use uuid::Uuid;

use crate::theme::ThemeTokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderStatus {
    Idle,
    Syncing { done: u32, total: u32 },
    Conflicts(usize),
    Error(String),
    PeerOffline,
}

impl FolderStatus {
    /// Text label for the status pill (status is never colour-only).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Idle => "Up to date".to_owned(),
            Self::Syncing { done, total } => format!("Syncing {done} of {total} files"),
            Self::Conflicts(1) => "1 conflict".to_owned(),
            Self::Conflicts(n) => format!("{n} conflicts"),
            Self::Error(_) => "Sync error".to_owned(),
            Self::PeerOffline => "Peer offline".to_owned(),
        }
    }

    fn tint(&self, tokens: ThemeTokens) -> Color {
        match self {
            Self::Idle => tokens.success,
            Self::Syncing { .. } => tokens.accent,
            Self::Conflicts(_) => tokens.warning,
            Self::Error(_) => tokens.danger,
            Self::PeerOffline => tokens.text_muted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRow {
    pub folder_id: Uuid,
    pub name: String,
    pub path: String,
    pub read_only: bool,
    pub status: FolderStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictRow {
    pub folder_id: Uuid,
    pub relative_path: String,
    pub conflict_copy_path: String,
    pub remote_device_name: String,
}

impl ConflictRow {
    /// File name of the conflict copy (last path component).
    #[must_use]
    pub fn conflict_copy_name(&self) -> &str {
        self.conflict_copy_path
            .rsplit('/')
            .next()
            .unwrap_or(&self.conflict_copy_path)
    }
}

impl From<DriveConflictNotice> for ConflictRow {
    fn from(n: DriveConflictNotice) -> Self {
        Self {
            folder_id: n.folder_id,
            relative_path: n.relative_path,
            conflict_copy_path: n.conflict_copy_path,
            remote_device_name: n.remote_device_name,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriveViewModel {
    pub folders: Vec<FolderRow>,
    pub conflicts: Vec<ConflictRow>,
    pub loading: bool,
    pub error: Option<String>,
}

impl DriveViewModel {
    #[must_use]
    pub fn at_limit(&self) -> bool {
        self.folders.len() >= MAX_SHARED_FOLDERS
    }

    #[must_use]
    pub fn can_add_folder(&self) -> bool {
        !self.loading && !self.at_limit()
    }

    /// Explanation shown beside the disabled Add button when the folder limit is reached.
    #[must_use]
    pub fn limit_message(&self) -> Option<String> {
        self.at_limit().then(|| {
            format!(
                "Limit reached: up to {MAX_SHARED_FOLDERS} folders can be shared. \
                 Stop sharing one to add another."
            )
        })
    }

    #[must_use]
    pub fn count_label(&self) -> String {
        format!(
            "{} of {MAX_SHARED_FOLDERS} shared folders",
            self.folders.len()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveMsg {
    AddFolder,
    RemoveFolder(Uuid),
    ToggleReadOnly(Uuid),
    /// `(folder_id, conflict_copy_path)`
    OpenConflict(Uuid, String),
    /// `(folder_id, conflict_copy_path)`
    DismissConflict(Uuid, String),
    Retry,
}

#[must_use]
pub fn view_inline(tokens: ThemeTokens, model: &DriveViewModel) -> Element<'_, DriveMsg> {
    let mut body = column![header(tokens), policy_note(tokens)].spacing(14);
    if let Some(err) = &model.error {
        body = body.push(error_card(tokens, err));
    }
    body = body
        .push(add_bar(tokens, model))
        .push(folders_section(tokens, model));
    if !model.folders.is_empty() {
        body = body.push(conflicts_section(tokens, model));
    }
    body.into()
}

#[must_use]
pub fn view(tokens: ThemeTokens, model: &DriveViewModel) -> Element<'_, DriveMsg> {
    scrollable(view_inline(tokens, model)).height(Fill).into()
}

fn header<'a>(tokens: ThemeTokens) -> Element<'a, DriveMsg> {
    column![
        text("Konnext Drive & Shared Folders").size(24),
        text("Which folders are in sync, and are there conflicts?")
            .size(13)
            .color(tokens.text_muted),
    ]
    .spacing(4)
    .into()
}

fn policy_note<'a>(tokens: ThemeTokens) -> Element<'a, DriveMsg> {
    card(
        tokens,
        column![
            row![
                text("Safe by design").size(15).width(Fill),
                pill(tokens, "OS Trash", tokens.success),
            ]
            .align_y(Alignment::Center),
            text(
                "Deletions go to the OS Trash and are never permanently deleted by Konnext, \
                 so they can be restored there."
            )
            .size(12)
            .color(tokens.text_muted),
            text(
                "Edits always beat deletes: if one device edits a file while another deletes \
                 it, the edited file is kept and restored."
            )
            .size(12)
            .color(tokens.text_muted),
        ]
        .spacing(6),
    )
}

fn error_card(tokens: ThemeTokens, message: &str) -> Element<'_, DriveMsg> {
    card(
        tokens,
        row![
            column![
                row![
                    pill(tokens, "Error", tokens.danger),
                    text("Shared folders could not be loaded").size(14),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(message).size(12).color(tokens.danger),
            ]
            .spacing(6)
            .width(Fill),
            action_button(tokens, "Retry", true, Some(DriveMsg::Retry)),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
}

fn add_bar(tokens: ThemeTokens, model: &DriveViewModel) -> Element<'_, DriveMsg> {
    let on_press = model.can_add_folder().then_some(DriveMsg::AddFolder);
    let mut info = column![text(model.count_label()).size(13).color(tokens.text_muted)].spacing(2);
    if let Some(limit) = model.limit_message() {
        info = info.push(text(limit).size(12).color(tokens.text_muted));
    }
    row![
        action_button(tokens, "Add shared folder", true, on_press),
        info.width(Fill),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn folders_section(tokens: ThemeTokens, model: &DriveViewModel) -> Element<'_, DriveMsg> {
    let rows: Vec<Element<'_, DriveMsg>> = if model.loading && model.folders.is_empty() {
        vec![placeholder(
            tokens,
            "Loading shared folders…",
            "Reading your shared folders and their sync state.",
        )]
    } else if model.folders.is_empty() {
        vec![placeholder(
            tokens,
            "No shared folders yet",
            "Add a folder to keep it in sync with your paired devices. Only folders you \
             add are shared; nothing else on this device is visible to peers.",
        )]
    } else {
        model
            .folders
            .iter()
            .map(|f| folder_row(tokens, f))
            .collect()
    };
    section(tokens, "Shared folders", rows)
}

fn folder_row(tokens: ThemeTokens, folder: &FolderRow) -> Element<'_, DriveMsg> {
    let id = folder.folder_id;
    let title = row![
        text(folder.name.as_str()).size(14).width(Fill),
        pill(tokens, folder.status.label(), folder.status.tint(tokens)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut col = column![
        title,
        text(folder.path.as_str()).size(12).color(tokens.text_muted)
    ]
    .spacing(4);

    if let FolderStatus::Syncing { done, total } = folder.status {
        col = col.push(sync_bar(tokens, done, total));
    }
    if let FolderStatus::Error(msg) = &folder.status {
        col = col.push(text(msg.as_str()).size(12).color(tokens.danger));
    }

    let controls = row![
        toggler(folder.read_only)
            .label("Read-only for peers")
            .size(18)
            .text_size(13)
            .on_toggle(move |_| DriveMsg::ToggleReadOnly(id)),
        Space::new().width(Fill),
        action_button(
            tokens,
            "Stop sharing",
            false,
            Some(DriveMsg::RemoveFolder(id))
        ),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    col.push(controls).spacing(8).into()
}

#[allow(
    clippy::cast_precision_loss,
    reason = "file counts only drive a progress bar"
)]
fn sync_fraction(done: u32, total: u32) -> f32 {
    if total == 0 {
        0.0
    } else {
        done.min(total) as f32 / total as f32
    }
}

fn sync_bar<'a>(tokens: ThemeTokens, done: u32, total: u32) -> Element<'a, DriveMsg> {
    let (track, fill, radius) = (
        Color {
            a: 0.18,
            ..tokens.text_muted
        },
        tokens.accent,
        tokens.metrics.control_radius,
    );
    progress_bar(0.0..=1.0, sync_fraction(done, total))
        .girth(6)
        .style(move |_: &Theme| progress_bar::Style {
            background: Background::Color(track),
            bar: Background::Color(fill),
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
        })
        .into()
}

fn conflicts_section(tokens: ThemeTokens, model: &DriveViewModel) -> Element<'_, DriveMsg> {
    let rows: Vec<Element<'_, DriveMsg>> = if model.conflicts.is_empty() {
        vec![placeholder(
            tokens,
            "No conflicts",
            "When two devices edit the same file, Konnext keeps both: the other version is \
             saved next to it as a conflict copy.",
        )]
    } else {
        model
            .conflicts
            .iter()
            .map(|c| conflict_row(tokens, c))
            .collect()
    };
    section(tokens, "Conflict copies", rows)
}

fn conflict_row(tokens: ThemeTokens, c: &ConflictRow) -> Element<'_, DriveMsg> {
    let open = DriveMsg::OpenConflict(c.folder_id, c.conflict_copy_path.clone());
    let dismiss = DriveMsg::DismissConflict(c.folder_id, c.conflict_copy_path.clone());
    row![
        column![
            row![
                text(c.conflict_copy_name()).size(14),
                pill(tokens, "Conflict copy", tokens.warning),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text(format!(
                "Original: {} · edited on {}",
                c.relative_path, c.remote_device_name
            ))
            .size(12)
            .color(tokens.text_muted),
        ]
        .spacing(4)
        .width(Fill),
        action_button(tokens, "Show conflict copy", true, Some(open)),
        action_button(tokens, "Dismiss", false, Some(dismiss)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

// ---- local primitives (views/mod.rs ones are tied to the app `Message`) ----

fn placeholder<'a>(tokens: ThemeTokens, title: &'a str, detail: &'a str) -> Element<'a, DriveMsg> {
    column![
        text(title).size(14),
        text(detail).size(12).color(tokens.text_muted)
    ]
    .spacing(4)
    .into()
}

fn card<'a>(
    tokens: ThemeTokens,
    content: impl Into<Element<'a, DriveMsg>>,
) -> Element<'a, DriveMsg> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(move |_| tokens.card_style())
        .into()
}

fn hairline<'a>(tokens: ThemeTokens) -> Element<'a, DriveMsg> {
    let color = tokens.border_color;
    container(Space::new().height(1))
        .width(Fill)
        .height(1)
        .style(move |_: &Theme| container::Style {
            background: Some(Background::Color(color)),
            ..container::Style::default()
        })
        .into()
}

fn section<'a>(
    tokens: ThemeTokens,
    heading: &'a str,
    rows: Vec<Element<'a, DriveMsg>>,
) -> Element<'a, DriveMsg> {
    let mut stacked: Vec<Element<'a, DriveMsg>> = Vec::with_capacity(rows.len() * 2);
    for (idx, item) in rows.into_iter().enumerate() {
        if idx > 0 {
            stacked.push(hairline(tokens));
        }
        stacked.push(container(item).padding([12, 16]).width(Fill).into());
    }
    let body = container(column(stacked))
        .width(Fill)
        .style(move |_| tokens.card_style());
    column![text(heading).size(13).color(tokens.text_muted), body]
        .spacing(6)
        .width(Fill)
        .into()
}

fn pill<'a>(tokens: ThemeTokens, label: impl Into<String>, tint: Color) -> Element<'a, DriveMsg> {
    container(text(label.into()).size(11).color(tint))
        .padding([2, 8])
        .style(move |_| tokens.badge_style(tint))
        .into()
}

fn action_button(
    tokens: ThemeTokens,
    label: &str,
    primary: bool,
    on_press: Option<DriveMsg>,
) -> Element<'_, DriveMsg> {
    let b = button(text(label).size(13))
        .padding([7, 13])
        .style(move |_, status| {
            if primary {
                tokens.primary_button_style(status)
            } else {
                tokens.secondary_button_style(status)
            }
        });
    match on_press {
        Some(msg) => b.on_press(msg).into(),
        None => b.into(),
    }
}

#[cfg(test)]
mod tests {
    use konnext_platform::theme::{ColorMode, DesktopStyle};

    use super::*;

    fn folder(n: usize, status: FolderStatus) -> FolderRow {
        FolderRow {
            folder_id: Uuid::new_v4(),
            name: format!("Folder {n}"),
            path: format!("/home/user/Folder{n}"),
            read_only: n.is_multiple_of(2),
            status,
        }
    }

    fn conflict() -> ConflictRow {
        ConflictRow {
            folder_id: Uuid::new_v4(),
            relative_path: "docs/plan.md".to_owned(),
            conflict_copy_path: "docs/plan (conflict from Laptop).md".to_owned(),
            remote_device_name: "Laptop".to_owned(),
        }
    }

    fn model_with(n: usize) -> DriveViewModel {
        DriveViewModel {
            folders: (0..n).map(|i| folder(i, FolderStatus::Idle)).collect(),
            ..DriveViewModel::default()
        }
    }

    fn build_all_styles(model: &DriveViewModel) {
        for style in [
            DesktopStyle::GnomeAdwaita,
            DesktopStyle::KdeBreeze,
            DesktopStyle::WindowsFluent,
            DesktopStyle::MacOsHig,
        ] {
            for mode in [ColorMode::Light, ColorMode::Dark] {
                let tokens = ThemeTokens::for_profile(style, mode, None, false);
                let _element: Element<'_, DriveMsg> = view(tokens, model);
            }
        }
    }

    #[test]
    fn empty_loading_error_and_ready_states_build() {
        build_all_styles(&DriveViewModel::default());
        build_all_styles(&DriveViewModel {
            loading: true,
            ..DriveViewModel::default()
        });
        build_all_styles(&DriveViewModel {
            error: Some("daemon unreachable".to_owned()),
            ..DriveViewModel::default()
        });
        let ready = DriveViewModel {
            folders: vec![
                folder(0, FolderStatus::Idle),
                folder(1, FolderStatus::Syncing { done: 3, total: 10 }),
                folder(2, FolderStatus::Syncing { done: 0, total: 0 }),
                folder(3, FolderStatus::Conflicts(2)),
                folder(4, FolderStatus::Error("disk full".to_owned())),
                folder(5, FolderStatus::PeerOffline),
            ],
            conflicts: vec![conflict()],
            ..DriveViewModel::default()
        };
        build_all_styles(&ready);
        build_all_styles(&DriveViewModel {
            loading: true,
            error: Some("stale".to_owned()),
            ..ready
        });
    }

    #[test]
    fn folder_limit_disables_add_with_explanation() {
        let below = model_with(MAX_SHARED_FOLDERS - 1);
        assert!(below.can_add_folder());
        assert_eq!(below.limit_message(), None);
        assert_eq!(below.count_label(), "9 of 10 shared folders");

        let full = model_with(MAX_SHARED_FOLDERS);
        assert!(!full.can_add_folder());
        let msg = full.limit_message().expect("limit message at the cap");
        assert!(msg.contains("10 folders"), "{msg}");
        assert!(msg.contains("Stop sharing"), "{msg}");
        build_all_styles(&full);
    }

    #[test]
    fn loading_blocks_add_without_limit_message() {
        let model = DriveViewModel {
            loading: true,
            ..model_with(2)
        };
        assert!(!model.can_add_folder());
        assert_eq!(model.limit_message(), None);
    }

    #[test]
    fn status_labels_are_text_for_every_status() {
        assert_eq!(FolderStatus::Idle.label(), "Up to date");
        assert_eq!(
            FolderStatus::Syncing { done: 3, total: 10 }.label(),
            "Syncing 3 of 10 files"
        );
        assert_eq!(FolderStatus::Conflicts(1).label(), "1 conflict");
        assert_eq!(FolderStatus::Conflicts(3).label(), "3 conflicts");
        assert_eq!(FolderStatus::Error("x".to_owned()).label(), "Sync error");
        assert_eq!(FolderStatus::PeerOffline.label(), "Peer offline");
    }

    #[test]
    fn sync_fraction_is_clamped() {
        assert!(sync_fraction(0, 0).abs() < f32::EPSILON);
        assert!((sync_fraction(5, 10) - 0.5).abs() < f32::EPSILON);
        assert!((sync_fraction(12, 10) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn conflict_copy_name_is_last_path_component() {
        assert_eq!(
            conflict().conflict_copy_name(),
            "plan (conflict from Laptop).md"
        );
        let flat = ConflictRow {
            conflict_copy_path: "a.txt".to_owned(),
            ..conflict()
        };
        assert_eq!(flat.conflict_copy_name(), "a.txt");
    }

    #[test]
    fn conflict_row_converts_from_wire_notice() {
        let id = Uuid::new_v4();
        let row = ConflictRow::from(DriveConflictNotice {
            folder_id: id,
            relative_path: "a/b.txt".to_owned(),
            conflict_copy_path: "a/b (conflict).txt".to_owned(),
            remote_device_name: "Phone".to_owned(),
        });
        assert_eq!(row.folder_id, id);
        assert_eq!(row.conflict_copy_name(), "b (conflict).txt");
        assert_eq!(row.remote_device_name, "Phone");
    }
}

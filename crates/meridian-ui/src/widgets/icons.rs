//! The bundled icons: Phosphor, Lucide and our own, all white so they tint.

use super::paint_icon;
use egui::{Color32, Response, Sense, Ui, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    ChevronRight,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    Check,
    Copy,
    Cross,
    Plus,
    ArrowUp,
    Stop,
    Terminal,
    Pencil,
    File,
    Paperclip,
    Search,
    Globe,
    Sliders,
    Wrench,
    List,
    Alert,
    Folder,
    Dots,
    Shield,
    Hand,
    LockKeyhole,
    Question,
    Image,
    Download,
    Branch,
    Code,
    Brain,
    LockOpen,
    Steer,
    Archive,
    Queue,
    Undo,
    Command,
    Trash,
    Gear,
    Palette,
    Sun,
    Moon,
    Sidebar,
    Monitor,
    /// One agent.
    Bot,
    /// Agents that work for another.
    Agents,
    PullRequest,
    Refresh,
}

pub(crate) const ICON_INDICATOR: f32 = 12.0;
pub(crate) const ICON_INLINE: f32 = 14.0;
pub(crate) const ICON_LABEL: f32 = 16.0;
pub(crate) const ICON_TOOLBAR: f32 = 18.0;

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect, icon, color);
    response
}

pub(crate) fn icon_image(icon: Icon) -> egui::Image<'static> {
    egui::Image::new(match icon {
        Icon::ChevronRight => egui::include_image!("../../assets/phosphor/caret-right.svg"),
        Icon::ChevronDown => egui::include_image!("../../assets/phosphor/caret-down.svg"),
        Icon::ChevronUp => egui::include_image!("../../assets/phosphor/caret-up.svg"),
        Icon::ChevronLeft => egui::include_image!("../../assets/phosphor/caret-left.svg"),
        Icon::Check => egui::include_image!("../../assets/phosphor/check.svg"),
        Icon::Copy => egui::include_image!("../../assets/phosphor/copy.svg"),
        Icon::Cross => egui::include_image!("../../assets/phosphor/x.svg"),
        Icon::Plus => egui::include_image!("../../assets/phosphor/plus.svg"),
        Icon::ArrowUp => egui::include_image!("../../assets/phosphor/arrow-up.svg"),
        Icon::Stop => egui::include_image!("../../assets/phosphor/stop.svg"),
        Icon::Terminal => egui::include_image!("../../assets/phosphor/terminal.svg"),
        Icon::Pencil => egui::include_image!("../../assets/meridian/pencil.svg"),
        Icon::File => egui::include_image!("../../assets/phosphor/file-text.svg"),
        Icon::Paperclip => egui::include_image!("../../assets/phosphor/paperclip.svg"),
        Icon::Search => egui::include_image!("../../assets/phosphor/magnifying-glass.svg"),
        Icon::Globe => egui::include_image!("../../assets/phosphor/globe-simple.svg"),
        Icon::Sliders => egui::include_image!("../../assets/phosphor/sliders-horizontal.svg"),
        Icon::Wrench => egui::include_image!("../../assets/phosphor/wrench.svg"),
        Icon::List => egui::include_image!("../../assets/meridian/checklist.svg"),
        Icon::Alert => egui::include_image!("../../assets/phosphor/warning.svg"),
        Icon::Folder => egui::include_image!("../../assets/phosphor/folder-simple.svg"),
        Icon::Dots => egui::include_image!("../../assets/phosphor/dots-three.svg"),
        Icon::Shield => egui::include_image!("../../assets/meridian/shield-check.svg"),
        Icon::Hand => egui::include_image!("../../assets/meridian/hand.svg"),
        Icon::LockKeyhole => egui::include_image!("../../assets/phosphor/lock-keyhole.svg"),
        Icon::Question => egui::include_image!("../../assets/phosphor/question.svg"),
        Icon::Image => egui::include_image!("../../assets/phosphor/image.svg"),
        Icon::Download => egui::include_image!("../../assets/phosphor/download-simple.svg"),
        Icon::Branch => egui::include_image!("../../assets/meridian/branch.svg"),
        Icon::Code => egui::include_image!("../../assets/phosphor/code.svg"),
        Icon::Brain => egui::include_image!("../../assets/phosphor/brain.svg"),
        Icon::LockOpen => egui::include_image!("../../assets/meridian/lock-open.svg"),
        Icon::Steer => egui::include_image!("../../assets/phosphor/arrow-bend-up-right.svg"),
        Icon::Archive => egui::include_image!("../../assets/phosphor/archive.svg"),
        Icon::Queue => egui::include_image!("../../assets/phosphor/stack-plus.svg"),
        Icon::Undo => egui::include_image!("../../assets/phosphor/arrow-counter-clockwise.svg"),
        Icon::Command => egui::include_image!("../../assets/phosphor/command.svg"),
        Icon::Trash => egui::include_image!("../../assets/phosphor/trash.svg"),
        Icon::Gear => egui::include_image!("../../assets/phosphor/gear-six.svg"),
        Icon::Palette => egui::include_image!("../../assets/phosphor/palette.svg"),
        Icon::Sun => egui::include_image!("../../assets/phosphor/sun.svg"),
        Icon::Moon => egui::include_image!("../../assets/phosphor/moon.svg"),
        Icon::Sidebar => egui::include_image!("../../assets/phosphor/sidebar-rounded.svg"),
        Icon::Monitor => egui::include_image!("../../assets/phosphor/monitor.svg"),
        Icon::Bot => egui::include_image!("../../assets/lucide/bot.svg"),
        Icon::Agents => egui::include_image!("../../assets/lucide/network.svg"),
        Icon::PullRequest => egui::include_image!("../../assets/phosphor/git-pull-request.svg"),
        Icon::Refresh => egui::include_image!("../../assets/phosphor/arrow-clockwise.svg"),
    })
}

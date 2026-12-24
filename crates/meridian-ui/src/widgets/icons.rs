//! The bundled icons: Phosphor, Lucide and our own, all white so they tint.

use super::paint_icon;
use egui::{Color32, Response, Sense, Ui, Vec2};

/// Declares every icon with its file, so none can lack one or escape the test
/// that draws them all.
macro_rules! icons {
    ($($(#[$about:meta])* $name:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($(#[$about])* $name,)*
        }

        impl Icon {
            #[cfg(test)]
            pub(super) const ALL: &[Self] = &[$(Self::$name,)*];

            fn source(self) -> egui::ImageSource<'static> {
                match self {
                    $(Self::$name => egui::include_image!($file),)*
                }
            }
        }
    };
}

icons! {
    ChevronRight => "../../assets/phosphor/caret-right.svg",
    ChevronDown => "../../assets/phosphor/caret-down.svg",
    ChevronUp => "../../assets/phosphor/caret-up.svg",
    ChevronLeft => "../../assets/phosphor/caret-left.svg",
    Check => "../../assets/phosphor/check.svg",
    Copy => "../../assets/phosphor/copy.svg",
    Cross => "../../assets/phosphor/x.svg",
    Plus => "../../assets/phosphor/plus.svg",
    ArrowUp => "../../assets/phosphor/arrow-up.svg",
    Stop => "../../assets/phosphor/stop.svg",
    /// Stops what the row is about, at the size of a row's icon.
    StopSolid => "../../assets/meridian/stop-solid.svg",
    Terminal => "../../assets/phosphor/terminal.svg",
    Pencil => "../../assets/meridian/pencil.svg",
    File => "../../assets/phosphor/file-text.svg",
    Paperclip => "../../assets/phosphor/paperclip.svg",
    Search => "../../assets/phosphor/magnifying-glass.svg",
    Globe => "../../assets/phosphor/globe-simple.svg",
    Sliders => "../../assets/phosphor/sliders-horizontal.svg",
    Wrench => "../../assets/phosphor/wrench.svg",
    List => "../../assets/meridian/checklist.svg",
    Alert => "../../assets/phosphor/warning.svg",
    Folder => "../../assets/phosphor/folder-simple.svg",
    Dots => "../../assets/phosphor/dots-three.svg",
    Shield => "../../assets/meridian/shield-check.svg",
    Hand => "../../assets/meridian/hand.svg",
    LockKeyhole => "../../assets/phosphor/lock-keyhole.svg",
    Question => "../../assets/phosphor/question.svg",
    Image => "../../assets/phosphor/image.svg",
    Download => "../../assets/phosphor/download-simple.svg",
    Branch => "../../assets/meridian/branch.svg",
    Code => "../../assets/phosphor/code.svg",
    Brain => "../../assets/phosphor/brain.svg",
    LockOpen => "../../assets/meridian/lock-open.svg",
    Steer => "../../assets/phosphor/arrow-bend-up-right.svg",
    Archive => "../../assets/phosphor/archive.svg",
    Queue => "../../assets/phosphor/stack-plus.svg",
    Undo => "../../assets/phosphor/arrow-counter-clockwise.svg",
    Command => "../../assets/phosphor/command.svg",
    Trash => "../../assets/phosphor/trash.svg",
    Gear => "../../assets/phosphor/gear-six.svg",
    Palette => "../../assets/phosphor/palette.svg",
    Sun => "../../assets/phosphor/sun.svg",
    Moon => "../../assets/phosphor/moon.svg",
    Sidebar => "../../assets/phosphor/sidebar-rounded.svg",
    Monitor => "../../assets/phosphor/monitor.svg",
    /// One agent.
    Bot => "../../assets/lucide/bot.svg",
    /// Agents that work for another.
    Agents => "../../assets/lucide/network.svg",
    PullRequest => "../../assets/phosphor/git-pull-request.svg",
    Refresh => "../../assets/phosphor/arrow-clockwise.svg",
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
    egui::Image::new(icon.source())
}

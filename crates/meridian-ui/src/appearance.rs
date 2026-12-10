//! What the user picked for the look of Meridian: light, dark or following
//! the system, which theme each mode uses, and the themes they made. Saved
//! as JSON beside Meridian's other local files.

use crate::theme::{self, BUILT_IN, MERIDIAN, Palette, Seed};
use egui::Theme;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomTheme {
    pub id: String,
    pub name: String,
    pub light: Seed,
    pub dark: Seed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub mode: Mode,
    /// Theme ids, built-in or custom, used in each mode.
    pub light_theme: String,
    pub dark_theme: String,
    pub custom_themes: Vec<CustomTheme>,
    /// The left sidebar is collapsed. Kept with the appearance so the window
    /// reopens the way it was left; files without it open expanded.
    pub sidebar_collapsed: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: Mode::System,
            light_theme: MERIDIAN.id.to_owned(),
            dark_theme: MERIDIAN.id.to_owned(),
            custom_themes: vec![],
            sidebar_collapsed: false,
        }
    }
}

/// A theme as the settings list shows it, wherever it came from.
#[derive(Clone, Copy)]
pub struct ThemeChoice<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub custom: bool,
    source: Source<'a>,
}

#[derive(Clone, Copy)]
enum Source<'a> {
    BuiltIn(&'static theme::BuiltIn),
    Custom(&'a CustomTheme),
}

impl ThemeChoice<'_> {
    pub fn seed(&self, mode: Theme) -> Seed {
        match (self.source, mode) {
            (Source::BuiltIn(theme), Theme::Light) => theme.light.seed,
            (Source::BuiltIn(theme), Theme::Dark) => theme.dark.seed,
            (Source::Custom(theme), Theme::Light) => theme.light,
            (Source::Custom(theme), Theme::Dark) => theme.dark,
        }
    }

    pub fn palette(&self, mode: Theme) -> Palette {
        match (self.source, mode) {
            (Source::BuiltIn(theme), Theme::Light) => theme.light.palette(),
            (Source::BuiltIn(theme), Theme::Dark) => theme.dark.palette(),
            (Source::Custom(_), _) => theme::derive(&self.seed(mode)),
        }
    }
}

impl Appearance {
    /// Built-in themes first, then the user's own in the order they made them.
    pub fn themes(&self) -> impl Iterator<Item = ThemeChoice<'_>> {
        let built_in = BUILT_IN.iter().map(|theme| ThemeChoice {
            id: theme.id,
            name: theme.name,
            custom: false,
            source: Source::BuiltIn(theme),
        });
        let custom = self.custom_themes.iter().map(|theme| ThemeChoice {
            id: &theme.id,
            name: &theme.name,
            custom: true,
            source: Source::Custom(theme),
        });
        built_in.chain(custom)
    }

    /// The theme with `id`, or Meridian when it no longer exists.
    pub fn theme(&self, id: &str) -> ThemeChoice<'_> {
        self.themes()
            .find(|theme| theme.id == id)
            .or_else(|| self.themes().next())
            .expect("Meridian is built in")
    }

    pub fn theme_for(&self, mode: Theme) -> ThemeChoice<'_> {
        self.theme(match mode {
            Theme::Light => &self.light_theme,
            Theme::Dark => &self.dark_theme,
        })
    }

    /// The mode on screen, given what the OS reports, if anything.
    pub fn effective_mode(&self, system: Option<Theme>) -> Theme {
        match self.mode {
            Mode::System => system.unwrap_or(Theme::Dark),
            Mode::Light => Theme::Light,
            Mode::Dark => Theme::Dark,
        }
    }

    /// Uses `id` in `mode`, or in both modes when `mode` is `None`.
    pub fn assign(&mut self, id: &str, mode: Option<Theme>) {
        if mode != Some(Theme::Dark) {
            id.clone_into(&mut self.light_theme);
        }
        if mode != Some(Theme::Light) {
            id.clone_into(&mut self.dark_theme);
        }
    }

    /// Adds `theme`, or replaces the one with its id.
    pub fn save_custom(&mut self, theme: CustomTheme) {
        match self
            .custom_themes
            .iter_mut()
            .find(|saved| saved.id == theme.id)
        {
            Some(saved) => *saved = theme,
            None => self.custom_themes.push(theme),
        }
    }

    /// Removes a custom theme. Modes that used it go back to Meridian.
    pub fn delete_custom(&mut self, id: &str) {
        self.custom_themes.retain(|theme| theme.id != id);
        for pick in [&mut self.light_theme, &mut self.dark_theme] {
            if pick == id {
                MERIDIAN.id.clone_into(pick);
            }
        }
    }

    pub fn new_custom_id(&self) -> String {
        (1..)
            .map(|number| format!("custom-{number}"))
            .find(|id| self.themes().all(|theme| theme.id != id))
            .expect("an unused id exists")
    }
}

/// Reads saved appearance settings. A missing file means the defaults.
pub fn load(path: &Path) -> Result<Appearance, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is not valid: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Appearance::default()),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

/// Replaces the saved settings in one step, so a crash never leaves half a file.
pub fn save(path: &Path, appearance: &Appearance) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut file, appearance)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom(appearance: &Appearance, name: &str) -> CustomTheme {
        let meridian = appearance.theme(MERIDIAN.id);
        CustomTheme {
            id: appearance.new_custom_id(),
            name: name.to_owned(),
            light: meridian.seed(Theme::Light),
            dark: meridian.seed(Theme::Dark),
        }
    }

    #[test]
    fn system_mode_follows_the_os_and_defaults_to_dark() {
        let mut appearance = Appearance::default();
        assert_eq!(appearance.effective_mode(Some(Theme::Light)), Theme::Light);
        assert_eq!(appearance.effective_mode(None), Theme::Dark);
        appearance.mode = Mode::Light;
        assert_eq!(appearance.effective_mode(Some(Theme::Dark)), Theme::Light);
    }

    #[test]
    fn assigning_a_theme_sets_one_mode_or_both() {
        let mut appearance = Appearance::default();
        appearance.assign("github", Some(Theme::Dark));
        assert_eq!(
            (
                appearance.light_theme.as_str(),
                appearance.dark_theme.as_str()
            ),
            ("meridian", "github")
        );
        appearance.assign("gruvbox", None);
        assert_eq!(appearance.theme_for(Theme::Light).name, "Gruvbox");
        assert_eq!(appearance.theme_for(Theme::Dark).name, "Gruvbox");
    }

    #[test]
    fn deleting_a_custom_theme_returns_its_modes_to_meridian() {
        let mut appearance = Appearance::default();
        let first = custom(&appearance, "Mine");
        appearance.save_custom(first.clone());
        let second = custom(&appearance, "Other");
        assert_ne!(first.id, second.id);
        appearance.save_custom(second.clone());
        appearance.assign(&first.id, Some(Theme::Light));
        appearance.assign(&second.id, Some(Theme::Dark));

        appearance.delete_custom(&first.id);

        assert_eq!(appearance.light_theme, "meridian");
        assert_eq!(appearance.dark_theme, second.id);
        assert_eq!(appearance.custom_themes, vec![second]);
    }

    #[test]
    fn unknown_theme_ids_fall_back_to_meridian() {
        let appearance = Appearance {
            dark_theme: "removed".into(),
            ..Appearance::default()
        };
        assert_eq!(appearance.theme_for(Theme::Dark).id, "meridian");
        assert_eq!(
            appearance.theme_for(Theme::Dark).palette(Theme::Dark),
            theme::MERIDIAN_DARK
        );
    }

    #[test]
    fn settings_survive_a_save_and_load_and_reject_bad_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nested").join("appearance.json");
        assert_eq!(load(&path), Ok(Appearance::default()));

        let mut appearance = Appearance {
            mode: Mode::Light,
            ..Appearance::default()
        };
        let mine = custom(&appearance, "Mine");
        appearance.assign(&mine.id, None);
        appearance.save_custom(mine);
        save(&path, &appearance).unwrap();
        assert_eq!(load(&path), Ok(appearance));

        std::fs::write(
            &path,
            r##"{"custom_themes":[{"id":"x","name":"x","light":{"background":"#zzz"}}]}"##,
        )
        .unwrap();
        assert!(load(&path).unwrap_err().contains("is not valid"));
    }

    #[test]
    fn partial_files_keep_defaults_for_missing_fields() {
        let appearance: Appearance = serde_json::from_str(r#"{"mode":"dark"}"#).unwrap();
        assert_eq!(appearance.mode, Mode::Dark);
        assert_eq!(appearance.light_theme, "meridian");
    }
}

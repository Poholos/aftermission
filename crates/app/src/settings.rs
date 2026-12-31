//! Preferences that survive a restart: theme, time axis, mode bands, which
//! panels are open and what the bottom one shows, map tiles and the server
//! they come from, the playback speed, how the other logs line up with the
//! first, recent files and the export folder. Stored through eframe's
//! key-value storage, a file next to the app's config on native.

use std::path::{Path, PathBuf};

use egui::ThemePreference;
use serde::{Deserialize, Serialize};

use crate::align::Align;
use crate::playback::Speed;
use crate::tileserver::TileServer;

/// The most logs opened together that the File menu keeps each of.
const MAX_TOGETHER: usize = 3;
/// Recent paths kept in the File menu.
const MAX_RECENT: usize = 8;

/// What the time axis reads in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TimeAxis {
    /// Seconds since the autopilot booted, the log's own clock.
    #[default]
    Boot,
    /// UTC through the first GPS fix; boot time when the log has none.
    Utc,
}

/// What the bottom panel lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BottomTab {
    #[default]
    Events,
    Parameters,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent toggles, each a setting in its own right"
)]
pub struct Settings {
    /// Dark unless the user asks otherwise: plots read better on a dark
    /// ground, whatever the desktop is set to.
    pub theme: ThemePreference,
    pub time_axis: TimeAxis,
    /// Flight mode bands behind the plot.
    pub show_modes: bool,
    /// The side panel unfolded.
    pub side_panel: bool,
    pub show_map: bool,
    /// The bottom panel, with the events list and the parameter table.
    /// Settings saved before the panel had tabs call it `show_events`.
    #[serde(alias = "show_events")]
    pub show_bottom: bool,
    pub bottom_tab: BottomTab,
    /// Map tiles downloaded from `tile_server`; off, the track draws on a
    /// plain background and nothing leaves the machine.
    pub online_tiles: bool,
    pub tile_server: TileServer,
    /// How fast the log plays; whether it plays is not kept.
    pub speed: Speed,
    /// The map keeps the vehicle in view, until moved by hand.
    pub follow_map: bool,
    /// How every log beside the first lines up with it. Builds before
    /// there was an automatic way saved `align`, chosen or not, so a choice
    /// there cannot be told from the default of the time: it is not read,
    /// and everyone starts on the default of now.
    #[serde(rename = "alignment")]
    pub align: Align,
    /// Most recent first.
    pub recent: Vec<PathBuf>,
    /// Where the last export went, for the next save dialog to open in.
    pub export_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::Dark,
            time_axis: TimeAxis::default(),
            show_modes: true,
            side_panel: true,
            show_map: true,
            show_bottom: true,
            bottom_tab: BottomTab::default(),
            online_tiles: true,
            tile_server: TileServer::default(),
            speed: Speed::default(),
            follow_map: true,
            align: Align::default(),
            recent: Vec::new(),
            export_dir: None,
        }
    }
}

impl Settings {
    const KEY: &str = "aftermission-settings";

    /// Read saved settings, or the defaults when there are none.
    #[must_use]
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| eframe::get_value(s, Self::KEY))
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, Self::KEY, self);
    }

    /// Put the logs at `paths`, opened together, at the front of the recent
    /// list, the first on top. Of more than a few the first alone: the list
    /// is short, and a large set would push out all that was there.
    pub fn remember_together(&mut self, paths: &[PathBuf]) {
        let few = if paths.len() > MAX_TOGETHER {
            1
        } else {
            paths.len()
        };
        for path in paths[..few].iter().rev() {
            self.remember(path);
        }
    }

    /// Put `path` at the front of the recent list: a log read from disk,
    /// which is the one kind that can be opened again.
    fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tileserver::{Chosen, Deepest};

    #[test]
    fn round_trips_through_ron_and_tolerates_missing_fields() {
        let mut settings = Settings {
            theme: ThemePreference::Light,
            time_axis: TimeAxis::Utc,
            show_modes: false,
            speed: Speed::default().faster(),
            follow_map: false,
            align: Align::Utc,
            tile_server: TileServer {
                chosen: Chosen::Another,
                address: "https://example.com/{z}/{x}/{y}.png?key=\"a b\"".into(),
                credit: "\u{a9} Example Maps".into(),
                deepest: Deepest::from(17),
            },
            ..Settings::default()
        };
        settings.remember(Path::new("flight.bin"));
        let text = ron::to_string(&settings).unwrap();
        let back: Settings = ron::from_str(&text).unwrap();
        assert_eq!(back, settings);

        // a settings file from an older build lacks newer fields
        let partial: Settings = ron::from_str("(side_panel: false)").unwrap();
        assert!(!partial.side_panel);
        assert_eq!(partial.theme, ThemePreference::Dark);
        assert_eq!(partial.time_axis, TimeAxis::Boot);
        assert!(partial.show_modes);
        assert!(partial.show_map && partial.show_bottom && partial.online_tiles);
        assert_eq!(partial.tile_server, TileServer::default());
        assert_eq!(partial.tile_server.chosen, Chosen::OpenStreetMap);
        assert_eq!(partial.bottom_tab, BottomTab::Events);
        assert_eq!(partial.speed, Speed::default());
        assert!(partial.follow_map);
        assert_eq!(partial.align, Align::Automatic);
        assert!(partial.recent.is_empty());
        assert_eq!(partial.export_dir, None);

        // the bottom panel's toggle keeps its saved value under its old name
        let renamed: Settings = ron::from_str("(show_events: false)").unwrap();
        assert!(!renamed.show_bottom);

        // the alignment under its old name was saved without being chosen
        let older: Settings = ron::from_str("(align: Utc, show_map: false)").unwrap();
        assert_eq!(older.align, Align::Automatic);
        assert!(!older.show_map, "the rest is read");

        // a speed past the last one on offer reads as the fastest
        let edited: Settings = ron::from_str("(speed: 99)").unwrap();
        assert_eq!(edited.speed, Speed::from(99));
        assert_eq!(edited.speed.label(), "60\u{d7}");

        // and so does a zoom no server has, with the rest of the file: the
        // defaults would ask OpenStreetMap in the named server's place
        for (level, read) in [("0", 1), ("300", 22), ("-1", 1)] {
            let text = format!(
                "(show_map: false, tile_server: (chosen: Another, address: \"a\", deepest: {level}))"
            );
            let edited: Settings = ron::from_str(&text).unwrap();
            assert!(!edited.show_map);
            assert_eq!(edited.tile_server.chosen, Chosen::Another);
            assert_eq!(edited.tile_server.address, "a");
            assert_eq!(u8::from(edited.tile_server.deepest), read);
        }
    }

    #[test]
    fn recent_list_dedupes_and_caps() {
        let mut settings = Settings::default();
        for i in 0..12 {
            settings.remember(Path::new(&format!("{i}.bin")));
        }
        settings.remember(Path::new("3.bin"));
        assert_eq!(settings.recent.len(), MAX_RECENT);
        assert_eq!(settings.recent[0], PathBuf::from("3.bin"));
        assert_eq!(settings.recent[1], PathBuf::from("11.bin"));
        assert_eq!(
            settings
                .recent
                .iter()
                .filter(|p| p.ends_with("3.bin"))
                .count(),
            1
        );
    }
}

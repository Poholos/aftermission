//! Where the map's tiles come from: OpenStreetMap, or a server the user
//! names by its address, with `{z}`, `{x}` and `{y}` where the zoom, the
//! column and the row go. Holds the setting, the checks of the address and
//! the window that edits it.
//!
//! An address that fails its checks gives no server at all, and never
//! OpenStreetMap in its place: whoever names another server may do it to
//! keep the area flown from that one.

use egui::Context;
use serde::{Deserialize, Serialize};
use walkers::TileId;
use walkers::sources::{Attribution, OpenStreetMap, TileUrls};

use crate::platform::Platform;

/// The window's title, and with an ellipsis the View menu's item for it.
pub const TITLE: &str = "Tile server";
/// The window's id.
pub const WINDOW_ID: &str = "tile_server_window";
/// What the menu and the start screen call a server whose address is not
/// usable, which has no name to show.
const UNNAMED: &str = "another server";
/// The name of the server the app starts with.
const DEFAULT_NAME: &str = "OpenStreetMap";
/// The address field's example, on a host set aside for examples.
const EXAMPLE: &str = "https://example.com/tiles/{z}/{x}/{y}.png";
/// What an address is made of, said under its field.
const PARTS: &str = "{z} is the zoom level, {x} the column and {y} the row. \
                     {-y} is the row counted from the bottom.";
/// Said whatever is chosen.
const ALWAYS: [&str; 2] = [
    "The server sees which areas you look at.",
    "Its terms of use are yours to meet.",
];
/// What a page can load tiles from, which the desktop is free of.
const IN_BROWSER: [&str; 2] = [
    "The server has to allow other sites to read its tiles.",
    "Its address has to start with https. A server on your own network needs the desktop app.",
];
/// The hover text of the deepest zoom.
const DEEPEST_HINT: &str = "Zoomed in past this level, the map enlarges its tiles. Lower it \
                            where the server has no closer pictures.";
/// Width of the window's fields, in points, where there is room for it: an
/// address of about 50 characters.
const FIELD_WIDTH: f32 = 380.0;
/// What the window takes beside its fields and around itself, in points.
const AROUND: f32 = 24.0;

/// Which server the tiles come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Chosen {
    #[default]
    OpenStreetMap,
    /// The one the address names.
    Another,
}

/// The deepest zoom level a server has tiles for. A number out of range in
/// an edited settings file is brought into it: failing to read it would
/// lose the whole file, and with it the choice of server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "i64", into = "u8")]
pub struct Deepest(u8);

impl Deepest {
    const MIN: u8 = 1;
    const MAX: u8 = 22;
}

impl Default for Deepest {
    /// OpenStreetMap's, which most servers of maps share.
    fn default() -> Self {
        Self(19)
    }
}

impl From<i64> for Deepest {
    fn from(level: i64) -> Self {
        let level = level.clamp(i64::from(Self::MIN), i64::from(Self::MAX));
        Self(u8::try_from(level).unwrap_or(Self::MAX))
    }
}

impl From<Deepest> for u8 {
    fn from(deepest: Deepest) -> Self {
        deepest.0
    }
}

/// The setting: the server chosen, and the other one's address, credit and
/// deepest zoom, which are kept while OpenStreetMap is chosen.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TileServer {
    pub chosen: Chosen,
    pub address: String,
    /// What the map's corner shows; empty, the server's name.
    pub credit: String,
    pub deepest: Deepest,
}

impl TileServer {
    /// The server to ask for tiles from on `platform`, or what is wrong
    /// with its address.
    pub fn server(&self, platform: Platform) -> Result<Server, Fault> {
        match self.chosen {
            Chosen::OpenStreetMap => Ok(Server {
                name: DEFAULT_NAME.to_string(),
                credit: Credit::OpenStreetMap,
                urls: Urls::OpenStreetMap,
            }),
            Chosen::Another => {
                let Address { name, parts } = Address::read(&self.address, platform)?;
                let credit = self.credit.trim();
                let credit = if credit.is_empty() { &name } else { credit };
                Ok(Server {
                    credit: Credit::Typed(credit.to_string()),
                    urls: Urls::Another {
                        parts,
                        deepest: self.deepest,
                    },
                    name,
                })
            }
        }
    }

    /// What the menu and the start screen call the server. Holds no part of
    /// the address but the server's name, since a key may be in the rest.
    pub fn name(&self, platform: Platform) -> String {
        self.server(platform)
            .map_or_else(|_| UNNAMED.to_string(), |server| server.name)
    }

    /// Whether both ask the same server for the same tiles. The credit has
    /// no part in that, nor has an address that is not in use.
    pub fn asks_as(&self, other: &Self) -> bool {
        self.chosen == other.chosen
            && (self.chosen == Chosen::OpenStreetMap
                || (self.address.trim() == other.address.trim() && self.deepest == other.deepest))
    }
}

/// A server that can be asked for tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// `tiles.example.com`
    pub name: String,
    pub credit: Credit,
    pub urls: Urls,
}

/// What the corner of the map shows while the tiles are on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credit {
    /// The link its license asks for.
    OpenStreetMap,
    /// As typed, with no link.
    Typed(String),
}

/// The address of each of a server's tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Urls {
    OpenStreetMap,
    Another { parts: Vec<Part>, deepest: Deepest },
}

/// A piece of an address, in the order they are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Zoom,
    Column,
    /// Counted from the top.
    Row,
    /// Counted from the bottom.
    RowFromBottom,
}

impl Part {
    /// The part `name` stands for between braces.
    fn named(name: &str) -> Option<Self> {
        match name {
            "z" => Some(Self::Zoom),
            "x" => Some(Self::Column),
            "y" => Some(Self::Row),
            "-y" => Some(Self::RowFromBottom),
            _ => None,
        }
    }
}

impl Urls {
    /// Whether the address starts with `http://`, which a page served over
    /// `https` may not get to load from.
    pub fn over_http(&self) -> bool {
        match self {
            Self::OpenStreetMap => false,
            Self::Another { parts, .. } => match parts.first() {
                Some(Part::Text(text)) => text
                    .get(..5)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http:")),
                _ => false,
            },
        }
    }
}

impl TileUrls for Urls {
    fn tile_url(&self, tile_id: TileId) -> String {
        let TileId { x, y, zoom } = tile_id;
        match self {
            Self::OpenStreetMap => OpenStreetMap.tile_url(tile_id),
            Self::Another { parts, .. } => parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => text.clone(),
                    Part::Zoom => zoom.to_string(),
                    Part::Column => x.to_string(),
                    Part::Row => y.to_string(),
                    Part::RowFromBottom => {
                        let rows = 2_u32.saturating_pow(u32::from(zoom));
                        rows.saturating_sub(1).saturating_sub(y).to_string()
                    }
                })
                .collect(),
        }
    }

    /// walkers takes only text fixed at build time, so a typed credit is
    /// not here: the map draws [`Server::credit`] itself.
    fn attribution(&self) -> Attribution {
        match self {
            Self::OpenStreetMap => OpenStreetMap.attribution(),
            Self::Another { .. } => Attribution {
                text: "",
                url: "",
                logo_light: None,
                logo_dark: None,
            },
        }
    }

    fn max_zoom(&self) -> u8 {
        match self {
            Self::OpenStreetMap => OpenStreetMap.max_zoom(),
            Self::Another { deepest, .. } => u8::from(*deepest),
        }
    }
}

/// Why an address is not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    Empty,
    /// It starts with neither `https://` nor `http://`.
    Scheme,
    /// No server's name follows the scheme.
    NoServer,
    Space,
    /// A `{` or `}` without its partner.
    Brace,
    /// `${z}`, as code writes it.
    Dollar(String),
    /// A name in braces that nothing is put for.
    Unknown(String),
    /// None of these is in it.
    Missing(&'static str),
    /// A user name before the server's, which a page cannot fetch from.
    User,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("Type the server's address"),
            Self::Scheme => f.write_str("The address has to start with https:// or http://"),
            Self::NoServer => f.write_str("A server's name has to follow https:// or http://"),
            Self::Space => f.write_str("The address has a space in it"),
            Self::Brace => f.write_str("The address has a { or a } without the other"),
            Self::Dollar(name) => write!(f, "Write {{{name}}} in place of ${{{name}}}"),
            Self::Unknown(name) => match name.as_str() {
                "s" => f.write_str(
                    "{s} stands for one of several server names: put one of them there, \
                     as the provider lists them",
                ),
                "r" => f.write_str("Leave {r} out"),
                "level" => f.write_str("Write {z} in place of {level}"),
                "row" => f.write_str("Write {y} in place of {row}"),
                "col" => f.write_str("Write {x} in place of {col}"),
                _ => write!(
                    f,
                    "Nothing can be put for {{{name}}}: only {{z}}, {{x}}, {{y}} and {{-y}} \
                     are filled in"
                ),
            },
            Self::Missing(parts) => write!(f, "The address has no {parts}"),
            Self::User => f.write_str(
                "A browser does not take a user name or password in an address; \
                 the desktop app does",
            ),
        }
    }
}

/// An address that passed its checks.
struct Address {
    /// The server's, without a user, a password or a port.
    name: String,
    parts: Vec<Part>,
}

impl Address {
    /// Read `address` as typed, or say what is wrong with it.
    fn read(address: &str, platform: Platform) -> Result<Self, Fault> {
        let address = address.trim();
        if address.is_empty() {
            return Err(Fault::Empty);
        }
        let after_scheme = address
            .split_once("://")
            .filter(|(scheme, _)| {
                ["https", "http"]
                    .iter()
                    .any(|known| scheme.eq_ignore_ascii_case(known))
            })
            .map(|(_, rest)| rest)
            .ok_or(Fault::Scheme)?;
        if address.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(Fault::Space);
        }
        // a key may follow the name with no slash between, and a backslash
        // counts as a slash to whatever fetches the address
        let authority = after_scheme
            .split(['/', '\\', '?', '#'])
            .next()
            .unwrap_or_default();
        let (user, host) = authority
            .rsplit_once('@')
            .map_or((None, authority), |(user, host)| (Some(user), host));
        let name = host_name(host).ok_or(Fault::NoServer)?;
        let parts = parts(address)?;
        if name.contains('{') {
            return Err(Fault::NoServer);
        }
        for (wanted, any_of) in [
            ("{z}", &[Part::Zoom][..]),
            ("{x}", &[Part::Column]),
            ("{y}", &[Part::Row, Part::RowFromBottom]),
        ] {
            if !parts.iter().any(|part| any_of.contains(part)) {
                return Err(Fault::Missing(wanted));
            }
        }
        if platform == Platform::Browser && user.is_some() {
            return Err(Fault::User);
        }
        Ok(Self { name, parts })
    }
}

/// The name in `host`, without its port. An address in square brackets is
/// kept whole, with its colons.
fn host_name(host: &str) -> Option<String> {
    let name = if host.starts_with('[') {
        let (inside, _) = host.split_once(']')?;
        format!("{inside}]")
    } else {
        host.split(':').next().unwrap_or_default().to_string()
    };
    (!name.is_empty() && name != "[]").then_some(name)
}

/// The pieces of `address`, what is in braces read as what it stands for.
fn parts(address: &str) -> Result<Vec<Part>, Fault> {
    let mut parts = Vec::new();
    let mut rest = address;
    while let Some((text, after)) = rest.split_once('{') {
        let (name, after) = after.split_once('}').ok_or(Fault::Brace)?;
        if text.contains('}') || name.contains('{') {
            return Err(Fault::Brace);
        }
        let part = Part::named(name).ok_or_else(|| Fault::Unknown(name.to_string()))?;
        if text.ends_with('$') {
            return Err(Fault::Dollar(name.to_string()));
        }
        parts.push(Part::Text(text.to_string()));
        parts.push(part);
        rest = after;
    }
    if rest.contains('}') {
        return Err(Fault::Brace);
    }
    parts.push(Part::Text(rest.to_string()));
    Ok(parts)
}

/// The window that edits the setting, on a copy until Apply, so nothing is
/// asked of half an address.
#[derive(Debug)]
pub struct TileWindow {
    draft: TileServer,
}

/// How a frame of the window ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// It stays open.
    Open,
    /// Closed, and nothing changes.
    Cancel,
    /// The setting to use from now on.
    Apply(TileServer),
}

impl TileWindow {
    /// The window, showing `saved`.
    pub fn new(saved: &TileServer) -> Self {
        Self {
            draft: saved.clone(),
        }
    }

    /// Draw the window. Apply waits for a change from `saved`, and for a
    /// usable address while another server is chosen: with OpenStreetMap
    /// chosen a bad one is kept as it is, so it is in nobody's way back.
    pub fn show(&mut self, ctx: &Context, platform: Platform, saved: &TileServer) -> Answer {
        let room = ctx.content_rect().width();
        let mut open = true;
        let mut answer = Answer::Open;
        egui::Window::new(TITLE)
            .id(egui::Id::unique(WINDOW_ID))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_max_width(FIELD_WIDTH.min(room - AROUND));
                // a phone held sideways is shorter than the window; the
                // window's own scrolling would keep it tall everywhere
                egui::ScrollArea::vertical()
                    .show(ui, |ui| answer = self.contents(ui, platform, saved));
            });
        if open { answer } else { Answer::Cancel }
    }

    fn contents(&mut self, ui: &mut egui::Ui, platform: Platform, saved: &TileServer) -> Answer {
        ui.radio_value(&mut self.draft.chosen, Chosen::OpenStreetMap, DEFAULT_NAME);
        ui.radio_value(&mut self.draft.chosen, Chosen::Another, "Another server");
        let another = self.draft.chosen == Chosen::Another;
        let fault = self.draft.server(platform).err();
        ui.add_enabled_ui(another, |ui| self.fields(ui, fault.as_ref()));
        ui.separator();
        let browser = match platform {
            Platform::Browser => &IN_BROWSER[..],
            Platform::Desktop => &[],
        };
        for line in ALWAYS.iter().chain(browser) {
            ui.label(*line);
        }
        let mut answer = Answer::Open;
        ui.horizontal(|ui| {
            // again, since a field may have changed it this frame
            let fault = self.draft.server(platform).err();
            let ready = fault.is_none() && self.draft != *saved;
            let why = fault.map_or_else(
                || "Nothing has changed".to_string(),
                |fault| fault.to_string(),
            );
            if ui
                .add_enabled(ready, egui::Button::new("Apply"))
                .on_disabled_hover_text(why)
                .clicked()
            {
                let mut applied = self.draft.clone();
                applied.address = applied.address.trim().to_string();
                applied.credit = applied.credit.trim().to_string();
                answer = Answer::Apply(applied);
            }
            if ui.button("Cancel").clicked() {
                answer = Answer::Cancel;
            }
        });
        answer
    }

    /// The other server's address, credit and deepest zoom, with what is
    /// wrong with the address under it.
    fn fields(&mut self, ui: &mut egui::Ui, fault: Option<&Fault>) {
        let label = ui.label("Address");
        ui.add(
            egui::TextEdit::singleline(&mut self.draft.address)
                .hint_text(EXAMPLE)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
        if let Some(fault) = fault {
            ui.colored_label(ui.visuals().warn_fg_color, fault.to_string());
        }
        ui.weak(PARTS);
        let label = ui.label("Credit, shown in the map's corner");
        ui.add(
            egui::TextEdit::singleline(&mut self.draft.credit)
                .hint_text("The server's name")
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label.id);
        ui.horizontal(|ui| {
            let label = ui.label("Deepest zoom");
            ui.add(egui::Slider::new(
                &mut self.draft.deepest.0,
                Deepest::MIN..=Deepest::MAX,
            ))
            .labelled_by(label.id)
            .on_hover_text(DEEPEST_HINT);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn another(address: &str) -> TileServer {
        TileServer {
            chosen: Chosen::Another,
            address: address.to_string(),
            ..TileServer::default()
        }
    }

    fn fault(address: &str) -> Option<Fault> {
        another(address).server(Platform::Desktop).err()
    }

    /// The address asked for the tile in column `x` and row `y`.
    fn url(address: &str, zoom: u8, x: u32, y: u32) -> String {
        let server = another(address).server(Platform::Desktop).unwrap();
        server.urls.tile_url(TileId { x, y, zoom })
    }

    fn name(address: &str) -> String {
        another(address).name(Platform::Desktop)
    }

    #[test]
    fn an_address_is_filled_in_for_each_tile() {
        assert_eq!(
            url(EXAMPLE, 14, 8500, 5700),
            "https://example.com/tiles/14/8500/5700.png"
        );
        // the row before the column, and spaces at the ends
        assert_eq!(
            url(" http://example.com/tile/{z}/{y}/{x} ", 3, 5, 2),
            "http://example.com/tile/3/2/5"
        );
        // a part twice, and a key as it was typed
        assert_eq!(
            url(
                "https://example.com/{z}/{x}/{y}?at={z}&key=a%20B-_~",
                3,
                5,
                2
            ),
            "https://example.com/3/5/2?at=3&key=a%20B-_~"
        );
        // the row from the bottom: the top row is the last, and back
        for (zoom, y, from_bottom) in [
            (0, 0, 0),
            (1, 0, 1),
            (3, 0, 7),
            (3, 7, 0),
            (22, 1, 4_194_302),
        ] {
            assert_eq!(
                url("https://example.com/{z}/{x}/{-y}", zoom, 0, y),
                format!("https://example.com/{zoom}/0/{from_bottom}")
            );
        }
        // whatever the scheme's case
        assert_eq!(fault("HTTPS://example.com/{z}/{x}/{y}"), None);
    }

    #[test]
    fn an_address_that_is_not_usable_says_why() {
        let unknown = |name: &str| Fault::Unknown(name.to_string());
        for (address, expected) in [
            ("", Fault::Empty),
            ("  ", Fault::Empty),
            ("example.com/{z}/{x}/{y}", Fault::Scheme),
            ("ftp://example.com/{z}/{x}/{y}", Fault::Scheme),
            ("https:/example.com/{z}/{x}/{y}", Fault::Scheme),
            ("https:///{z}/{x}/{y}", Fault::NoServer),
            ("https://:8080/{z}/{x}/{y}", Fault::NoServer),
            ("https://a@/{z}/{x}/{y}", Fault::NoServer),
            ("https://?{z}/{x}/{y}", Fault::NoServer),
            ("https://[]/{z}/{x}/{y}", Fault::NoServer),
            ("https://[fd00::5/{z}/{x}/{y}", Fault::NoServer),
            ("https://{z}.example.com/{x}/{y}", Fault::NoServer),
            ("https://example.com/my tiles/{z}/{x}/{y}", Fault::Space),
            ("https://example.com/{z}/{x}/{y", Fault::Brace),
            ("https://example.com/{z}/x}/{y}", Fault::Brace),
            ("https://example.com/{z}/{x}/{y}}", Fault::Brace),
            ("https://example.com/{{z}/{x}/{y}", Fault::Brace),
            (
                "https://example.com/${z}/{x}/{y}",
                Fault::Dollar("z".into()),
            ),
            ("https://{s}.example.com/{z}/{x}/{y}", unknown("s")),
            ("https://example.com/{z}/{x}/{y}{r}.png", unknown("r")),
            ("https://example.com/{level}/{row}/{col}", unknown("level")),
            ("https://example.com/{z}/{row}/{col}", unknown("row")),
            ("https://example.com/{z}/{y}/{col}", unknown("col")),
            ("https://example.com/{z}/{x}/{Y}", unknown("Y")),
            ("https://example.com/{x}/{y}", Fault::Missing("{z}")),
            ("https://example.com/{z}/{y}", Fault::Missing("{x}")),
            ("https://example.com/{z}/{x}", Fault::Missing("{y}")),
        ] {
            assert_eq!(fault(address), Some(expected), "{address}");
        }
        // the names providers print come with what to write
        for (fault, says) in [
            (unknown("s"), "put one of them there"),
            (unknown("r"), "Leave {r} out"),
            (unknown("level"), "Write {z} in place of {level}"),
            (unknown("row"), "Write {y} in place of {row}"),
            (unknown("col"), "Write {x} in place of {col}"),
            (unknown("Y"), "Nothing can be put for {Y}"),
            (Fault::Dollar("z".into()), "Write {z} in place of ${z}"),
            (Fault::Missing("{x}"), "The address has no {x}"),
        ] {
            assert!(fault.to_string().contains(says), "{fault}");
        }
    }

    #[test]
    fn a_page_takes_no_user_in_an_address() {
        let named = another("https://me:secret@example.com/{z}/{x}/{y}");
        assert_eq!(named.server(Platform::Desktop).err(), None);
        assert_eq!(named.server(Platform::Browser).err(), Some(Fault::User));
        // an @ past the name is no user
        let later = another("https://example.com/@2x/{z}/{x}/{y}");
        assert_eq!(later.server(Platform::Browser).err(), None);
    }

    #[test]
    fn a_server_is_named_without_anything_that_may_be_secret() {
        for (address, expected) in [
            (EXAMPLE, "example.com"),
            ("http://example.com:8080/{z}/{x}/{y}", "example.com"),
            (
                "https://me:p@ss@example.com:8080/{z}/{x}/{y}",
                "example.com",
            ),
            ("https://example.com?key=abc&t={z}/{x}/{y}", "example.com"),
            ("https://example.com#abc{z}/{x}/{y}", "example.com"),
            ("https://example.com\\abc/{z}/{x}/{y}", "example.com"),
            ("http://[fd00::5]:8080/{z}/{x}/{y}", "[fd00::5]"),
            ("http://localhost:8080/{z}/{x}/{y}", "localhost"),
            ("https://example.com/{key}/{z}/{x}/{y}", UNNAMED),
        ] {
            assert_eq!(name(address), expected, "{address}");
        }
        assert_eq!(TileServer::default().name(Platform::Browser), DEFAULT_NAME);
    }

    #[test]
    fn a_failed_address_never_turns_into_openstreetmap() {
        assert_eq!(fault("nonsense"), Some(Fault::Scheme));
        assert_eq!(name("nonsense"), UNNAMED);
        // chosen, OpenStreetMap does not mind the address kept beside it
        let kept = TileServer {
            chosen: Chosen::OpenStreetMap,
            ..another("nonsense")
        };
        assert_eq!(
            kept.server(Platform::Desktop).unwrap().urls,
            Urls::OpenStreetMap
        );
    }

    #[test]
    fn the_credit_is_as_typed_or_the_servers_name() {
        let credit = |typed: &str| {
            let server = TileServer {
                credit: typed.to_string(),
                ..another(EXAMPLE)
            };
            server.server(Platform::Desktop).unwrap().credit
        };
        assert_eq!(credit("Example Maps"), Credit::Typed("Example Maps".into()));
        assert_eq!(credit("  "), Credit::Typed("example.com".into()));
    }

    #[test]
    fn the_deepest_zoom_is_brought_into_range() {
        for (level, expected) in [(-1, 1), (0, 1), (1, 1), (17, 17), (22, 22), (300, 22)] {
            assert_eq!(u8::from(Deepest::from(level)), expected);
        }
        let server = TileServer {
            deepest: Deepest::from(17),
            ..another(EXAMPLE)
        };
        assert_eq!(
            server.server(Platform::Desktop).unwrap().urls.max_zoom(),
            17
        );
        assert_eq!(Urls::OpenStreetMap.max_zoom(), 19);
    }

    #[test]
    fn only_what_is_asked_for_tells_two_servers_apart() {
        let base = another(EXAMPLE);
        let with = |change: fn(&mut TileServer)| {
            let mut other = base.clone();
            change(&mut other);
            other
        };
        assert!(base.asks_as(&with(|s| s.credit = "Example".into())));
        assert!(base.asks_as(&with(|s| s.address.push(' '))));
        assert!(!base.asks_as(&with(|s| s.address.push('2'))));
        assert!(!base.asks_as(&with(|s| s.deepest = Deepest::from(12))));
        assert!(!base.asks_as(&with(|s| s.chosen = Chosen::OpenStreetMap)));
        // an address that is not in use has no part in it
        let kept = with(|s| s.chosen = Chosen::OpenStreetMap);
        assert!(kept.asks_as(&TileServer::default()));
    }
}

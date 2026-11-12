mod preset;

use crate::color::{Color, BLACK};
use crate::device::CURRENT_DEVICE;
use crate::frontlight::LightLevels;
use crate::metadata::{SortMethod, TextAlign};
use crate::unit::mm_to_px;
use fxhash::FxHashSet;
use lazy_static::lazy_static;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fmt::{self, Debug};
use std::ops::Index;
use std::path::PathBuf;

pub use self::preset::{guess_frontlight, LightPreset};

pub const SETTINGS_PATH: &str = "Settings.toml";

// The three storage roots are per-device, because the Kindle userstore is
// mounted somewhere else entirely. They stay `&'static str`, so every existing
// use site is unchanged apart from a deref; the Kobo values are byte-identical
// to the constants they replace.
//
// A `&'static str` behind lazy_static rather than a function is the smallest
// mechanism that works here: `PathBuf::from(*INTERNAL_CARD_ROOT)` and
// `statvfs(*INTERNAL_CARD_ROOT)` both still take a plain string, and nothing
// downstream learns that these are now computed.
lazy_static! {
    pub static ref DEFAULT_FONT_PATH: &'static str = if CURRENT_DEVICE.is_kindle() {
        "/mnt/us/fonts"
    } else {
        "/mnt/onboard/fonts"
    };

    /// The library root. On the PW3 this is the userstore — `/mnt/us` is
    /// `/Volumes/Kindle` seen from the Mac — with books in a subdirectory of
    /// their own, so Plato's library index never has to walk past Amazon's
    /// `documents/`, `system/` and the KOReader install.
    pub static ref INTERNAL_CARD_ROOT: &'static str = if CURRENT_DEVICE.is_kindle() {
        "/mnt/us/books"
    } else {
        "/mnt/onboard"
    };

    /// The PW3 has no removable storage at all (`has_removable_storage()` is
    /// false for it). The second library therefore points at the userstore
    /// root, which is a useful thing to browse rather than a path that will
    /// never exist.
    pub static ref EXTERNAL_CARD_ROOT: &'static str = if CURRENT_DEVICE.is_kindle() {
        "/mnt/us"
    } else {
        "/mnt/sd"
    };
}
pub const LOGO_SPECIAL_PATH: &str = "logo:";
pub const COVER_SPECIAL_PATH: &str = "cover:";
// Default font size in points.
pub const DEFAULT_FONT_SIZE: f32 = 9.0;
// Default margin width in millimeters.
pub const DEFAULT_MARGIN_WIDTH: i32 = 2;
// Default line height in ems.
pub const DEFAULT_LINE_HEIGHT: f32 = 1.2;
// Default font family name.
pub const DEFAULT_FONT_FAMILY: &str = "Libertinus Serif";
// Default text alignment.
pub const DEFAULT_TEXT_ALIGN: TextAlign = TextAlign::Left;
pub const HYPHEN_PENALTY: i32 = 50;
pub const STRETCH_TOLERANCE: f32 = 1.26;

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RotationLock {
    Landscape,
    Portrait,
    Current,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ButtonScheme {
    Natural,
    Inverted,
}

impl fmt::Display for ButtonScheme {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Debug::fmt(self, f)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntermKind {
    Suspend,
    PowerOff,
    Share,
}

impl IntermKind {
    pub fn text(&self) -> &str {
        match self {
            IntermKind::Suspend => "Sleeping",
            IntermKind::PowerOff => "Powered off",
            IntermKind::Share => "Shared",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Intermissions {
    suspend: PathBuf,
    power_off: PathBuf,
    share: PathBuf,
}

impl Index<IntermKind> for Intermissions {
    type Output = PathBuf;

    fn index(&self, key: IntermKind) -> &Self::Output {
        match key {
            IntermKind::Suspend => &self.suspend,
            IntermKind::PowerOff => &self.power_off,
            IntermKind::Share => &self.share,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    pub selected_library: usize,
    pub keyboard_layout: String,
    pub frontlight: bool,
    pub wifi: bool,
    /// Kindle fork: the name the mDNS responder claims, `.local` implied --
    /// `platokin` answers to `platokin.local`.  Compile-time configuration is
    /// the rule in this fork, but a *name* is the one thing two readers on one
    /// LAN must not share, so it earns a key.  Empty disables the responder.
    ///
    /// Note the deployed `Settings.toml` decides: a serde default applies only
    /// when the key is ABSENT (CLAUDE.md, 2026-08-11).  Plato rewrites the file
    /// on suspend and on exit, so the key materialises there on its own.
    pub mdns_name: String,
    pub inverted: bool,
    pub sleep_cover: bool,
    pub auto_share: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_lock: Option<RotationLock>,
    pub button_scheme: ButtonScheme,
    pub auto_suspend: f32,
    pub auto_power_off: f32,
    pub time_format: String,
    pub date_format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_urls_queue: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<LibrarySettings>,
    pub intermissions: Intermissions,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub frontlight_presets: Vec<LightPreset>,
    pub home: HomeSettings,
    pub reader: ReaderSettings,
    pub import: ImportSettings,
    pub dictionary: DictionarySettings,
    pub news: NewsSettings,
    pub sketch: SketchSettings,
    pub calculator: CalculatorSettings,
    pub sync: SyncSettings,
    pub battery: BatterySettings,
    pub frontlight_levels: LightLevels,
}

/// The folder-sync application: mirror a folder from a computer on the LAN
/// into the library.  See `crates/foldersync`.
///
/// Deliberately *not* a `Hook`: a hook fires on navigation, which makes every
/// glance at a directory start a network operation, and leaving the directory
/// -- opening a document, say -- kills the transfer.  Syncing is something you
/// ask for, so it lives on the Applications menu instead.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct SyncSettings {
    /// The fetcher program, relative to Plato's working directory.
    pub program: PathBuf,
    /// Where fetched documents land, relative to the library root.
    pub path: PathBuf,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            program: PathBuf::from("bin/folder_fetcher/folder_fetcher"),
            path: PathBuf::default(),
        }
    }
}

impl SyncSettings {
    /// Whether to offer the app at all.  Asked when the menu is built, so a
    /// reader with no fetcher installed never sees an entry that cannot work.
    pub fn is_available(&self) -> bool {
        crate::helpers::is_installed(&self.program)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LibraryMode {
    Database,
    Filesystem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct LibrarySettings {
    pub name: String,
    pub path: PathBuf,
    pub mode: LibraryMode,
    pub sort_method: SortMethod,
    pub first_column: FirstColumn,
    pub second_column: SecondColumn,
    pub thumbnail_previews: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<Hook>,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        LibrarySettings {
            name: "Unnamed".to_string(),
            path: env::current_dir()
                .ok()
                .unwrap_or_else(|| PathBuf::from("/")),
            mode: LibraryMode::Database,
            sort_method: SortMethod::Opened,
            first_column: FirstColumn::TitleAndAuthor,
            second_column: SecondColumn::Progress,
            thumbnail_previews: true,
            hooks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct ImportSettings {
    pub unshare_trigger: bool,
    pub startup_trigger: bool,
    pub sync_metadata: bool,
    pub metadata_kinds: FxHashSet<String>,
    pub allowed_kinds: FxHashSet<String>,
}

/// Which sites the news reader offers, and how it renders them.
///
/// Hacker News is built in and always present. Everything else is a feed named
/// here, which is what "a few dedicated sites" means in practice: adding one is
/// an edit to `Settings.toml`, not a build.
///
/// ```toml
/// [[news.feeds]]
/// id = "simonw"
/// title = "Simon Willison"
/// url = "https://simonwillison.net/atom/everything/"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct NewsSettings {
    pub margin_width: i32,
    pub font_size: f32,
    /// How much of a feed entry's blurb to show, in characters.
    pub blurb_chars: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub feeds: Vec<FeedSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct FeedSettings {
    /// Short and stable: it names the source in the link scheme and in the
    /// saved position, so renaming one loses your place in it.
    pub id: String,
    pub title: String,
    pub url: String,
}

impl Default for NewsSettings {
    fn default() -> Self {
        NewsSettings {
            // The dictionary's numbers, for the same reason: this is a screen
            // of short paragraphs read at arm's length, not a novel.
            font_size: 11.0,
            margin_width: 4,
            blurb_chars: crate::news::feed::DEFAULT_BLURB_CHARS,
            feeds: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct DictionarySettings {
    pub margin_width: i32,
    pub font_size: f32,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub languages: BTreeMap<String, Vec<String>>,
}

impl Default for DictionarySettings {
    fn default() -> Self {
        DictionarySettings {
            font_size: 11.0,
            margin_width: 4,
            languages: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct SketchSettings {
    pub save_path: PathBuf,
    pub notify_success: bool,
    pub pen: Pen,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct CalculatorSettings {
    pub font_size: f32,
    pub margin_width: i32,
    pub history_size: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Pen {
    pub size: i32,
    pub color: Color,
    pub dynamic: bool,
    pub amplitude: f32,
    pub min_speed: f32,
    pub max_speed: f32,
}

impl Default for Pen {
    fn default() -> Self {
        Pen {
            size: 2,
            color: BLACK,
            dynamic: true,
            amplitude: 4.0,
            min_speed: 0.0,
            max_speed: mm_to_px(254.0, CURRENT_DEVICE.dpi),
        }
    }
}

impl Default for SketchSettings {
    fn default() -> Self {
        SketchSettings {
            save_path: PathBuf::from("Sketches"),
            notify_success: true,
            pen: Pen::default(),
        }
    }
}

impl Default for CalculatorSettings {
    fn default() -> Self {
        CalculatorSettings {
            font_size: 8.0,
            margin_width: 2,
            history_size: 4096,
        }
    }
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Columns {
    first: FirstColumn,
    second: SecondColumn,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirstColumn {
    TitleAndAuthor,
    FileName,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecondColumn {
    Progress,
    Year,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Hook {
    pub path: PathBuf,
    pub program: PathBuf,
    pub sort_method: Option<SortMethod>,
    pub first_column: Option<FirstColumn>,
    pub second_column: Option<SecondColumn>,
}

impl Default for Hook {
    fn default() -> Self {
        Hook {
            path: PathBuf::default(),
            program: PathBuf::default(),
            sort_method: None,
            first_column: None,
            second_column: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct HomeSettings {
    pub address_bar: bool,
    pub navigation_bar: bool,
    pub max_levels: usize,
    pub max_trash_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct RefreshRateSettings {
    #[serde(flatten)]
    pub global: RefreshRatePair,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub by_kind: HashMap<String, RefreshRatePair>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct RefreshRatePair {
    pub regular: u8,
    pub inverted: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct ReaderSettings {
    pub finished: FinishedAction,
    pub south_east_corner: SouthEastCornerAction,
    pub bottom_right_gesture: BottomRightGestureAction,
    pub south_strip: SouthStripAction,
    pub west_strip: WestStripAction,
    pub east_strip: EastStripAction,
    pub strip_width: f32,
    pub corner_width: f32,
    pub font_path: String,
    pub font_family: String,
    pub font_size: f32,
    pub min_font_size: f32,
    pub max_font_size: f32,
    pub text_align: TextAlign,
    pub margin_width: i32,
    pub min_margin_width: i32,
    pub max_margin_width: i32,
    pub line_height: f32,
    pub continuous_fit_to_width: bool,
    /// Detect a paginated document's content box on first open and store it as
    /// its cropping margins. Never overrides a crop that already exists,
    /// whether it was detected or dragged out by hand.
    pub auto_crop: bool,
    /// How many body pages `auto_crop` samples. Each one costs an fz_stext
    /// extraction at open, which is the setting's only real cost.
    pub crop_sample_pages: usize,
    /// Detect whether a paginated document is set in two columns, on the same
    /// sample and in the same pass as `auto_crop`, and if it is, read it one
    /// column at a time. Decided once per document and stored with it, so
    /// turning this off later leaves the documents already measured alone.
    pub auto_columns: bool,
    /// How many text rows a screenful repeats from the one before it, in
    /// continuous mode. Zero restores the old behaviour of advancing by
    /// exactly one screen.
    ///
    /// Rows, not pixels: the overlap is resolved against the page's own text
    /// line boxes, so it is the same two lines at any zoom, and it lands on a
    /// line boundary rather than through one.
    pub scroll_overlap_lines: usize,
    pub ignore_document_css: bool,
    pub dithered_kinds: FxHashSet<String>,
    /// Per-filetype overrides of the defaults above, keyed by the same
    /// lowercase extension `FileInfo::kind` carries. Only the two settings a
    /// filetype plausibly wants to differ on are overridable; everything else
    /// stays one number for the whole device.
    ///
    /// The order of preference is document, then kind, then `[reader]`, so a
    /// size dialled in on one book still wins, and a kind that isn't named
    /// here behaves exactly as it did before this existed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<String, KindSettings>,
    pub paragraph_breaker: ParagraphBreakerSettings,
    pub refresh_rate: RefreshRateSettings,
}

impl ReaderSettings {
    /// The size a freshly opened document of this kind is laid out at.
    pub fn font_size_for(&self, kind: &str) -> f32 {
        self.kinds
            .get(kind)
            .and_then(|k| k.font_size)
            .unwrap_or(self.font_size)
    }

    /// The margin, in millimeters, a freshly opened document of this kind is
    /// laid out with.
    pub fn margin_width_for(&self, kind: &str) -> i32 {
        self.kinds
            .get(kind)
            .and_then(|k| k.margin_width)
            .unwrap_or(self.margin_width)
    }
}

/// What one filetype changes about the reader defaults. Both fields are
/// optional: absent means "whatever `[reader]` says".
#[derive(Debug, Copy, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct KindSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_width: Option<i32>,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct ParagraphBreakerSettings {
    pub hyphen_penalty: i32,
    pub stretch_tolerance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct BatterySettings {
    pub warn: f32,
    pub power_off: f32,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FinishedAction {
    Notify,
    Close,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SouthEastCornerAction {
    NextPage,
    GoToPage,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BottomRightGestureAction {
    ToggleDithered,
    ToggleInverted,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SouthStripAction {
    ToggleBars,
    NextPage,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EastStripAction {
    PreviousPage,
    NextPage,
    None,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WestStripAction {
    PreviousPage,
    NextPage,
    None,
}

impl Default for RefreshRateSettings {
    fn default() -> Self {
        RefreshRateSettings {
            global: RefreshRatePair {
                regular: 8,
                inverted: 2,
            },
            by_kind: HashMap::new(),
        }
    }
}

impl Default for HomeSettings {
    fn default() -> Self {
        HomeSettings {
            address_bar: false,
            navigation_bar: true,
            max_levels: 3,
            max_trash_size: 32 * (1 << 20),
        }
    }
}

impl Default for ParagraphBreakerSettings {
    fn default() -> Self {
        ParagraphBreakerSettings {
            hyphen_penalty: HYPHEN_PENALTY,
            stretch_tolerance: STRETCH_TOLERANCE,
        }
    }
}

impl Default for ReaderSettings {
    fn default() -> Self {
        ReaderSettings {
            finished: FinishedAction::Close,
            south_east_corner: SouthEastCornerAction::GoToPage,
            bottom_right_gesture: BottomRightGestureAction::ToggleDithered,
            south_strip: SouthStripAction::ToggleBars,
            west_strip: WestStripAction::PreviousPage,
            east_strip: EastStripAction::NextPage,
            strip_width: 0.6,
            corner_width: 0.4,
            font_path: DEFAULT_FONT_PATH.to_string(),
            font_family: DEFAULT_FONT_FAMILY.to_string(),
            font_size: DEFAULT_FONT_SIZE,
            // The bounds are absolute rather than derived from the defaults
            // above. They describe the range this screen is legible over,
            // which is a property of the panel, not of wherever the default
            // happens to sit -- and the default now sits at the dense end, so
            // deriving would put large print and a roomy margin out of the
            // menu's reach entirely.
            min_font_size: 5.5,
            max_font_size: 16.5,
            text_align: DEFAULT_TEXT_ALIGN,
            margin_width: DEFAULT_MARGIN_WIDTH,
            min_margin_width: 0,
            max_margin_width: 10,
            line_height: DEFAULT_LINE_HEIGHT,
            continuous_fit_to_width: true,
            auto_crop: true,
            crop_sample_pages: 16,
            auto_columns: true,
            scroll_overlap_lines: 2,
            ignore_document_css: false,
            dithered_kinds: ["cbz", "png", "jpg", "jpeg"]
                .iter()
                .map(|k| k.to_string())
                .collect(),
            // Markdown is what `platonic` pushes off the Mac -- plans, notes,
            // source files -- and it is read as reference, not as prose. It
            // wants as much on the page as the screen will carry, where an
            // EPUB wants a comfortable measure.
            kinds: [(
                "md".to_string(),
                KindSettings {
                    font_size: Some(6.5),
                    margin_width: Some(1),
                },
            )]
            .into_iter()
            .collect(),
            paragraph_breaker: ParagraphBreakerSettings::default(),
            refresh_rate: RefreshRateSettings::default(),
        }
    }
}

impl Default for ImportSettings {
    fn default() -> Self {
        ImportSettings {
            unshare_trigger: true,
            startup_trigger: true,
            sync_metadata: true,
            metadata_kinds: ["epub", "pdf", "djvu"]
                .iter()
                .map(|k| k.to_string())
                .collect(),
            allowed_kinds: [
                "pdf", "djvu", "epub", "fb2", "txt", "md", "xps", "oxps", "mobi", "cbz",
            ]
            .iter()
            .map(|k| k.to_string())
            .collect(),
        }
    }
}

impl Default for BatterySettings {
    fn default() -> Self {
        BatterySettings {
            warn: 10.0,
            power_off: 3.0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        // The Kindle has no /mnt/onboard: the Dropbox and KePub libraries are
        // Kobo card paths, and on a Kindle they fail at open time with
        // "can't create library root /mnt/onboard/.kobo/dropbox: No such file"
        // -- noise in the log on every start, for libraries that cannot exist.
        let mut libraries = vec![
            LibrarySettings {
                name: "On Board".to_string(),
                path: PathBuf::from(*INTERNAL_CARD_ROOT),
                hooks: vec![Hook {
                    path: PathBuf::from("Articles"),
                    program: PathBuf::from("bin/article_fetcher/article_fetcher"),
                    sort_method: Some(SortMethod::Added),
                    first_column: Some(FirstColumn::TitleAndAuthor),
                    second_column: Some(SecondColumn::Progress),
                }],
                ..Default::default()
            },
            LibrarySettings {
                name: "Removable".to_string(),
                path: PathBuf::from(*EXTERNAL_CARD_ROOT),
                ..Default::default()
            },
        ];
        if !CURRENT_DEVICE.is_kindle() {
            libraries.push(LibrarySettings {
                name: "Dropbox".to_string(),
                path: PathBuf::from("/mnt/onboard/.kobo/dropbox"),
                ..Default::default()
            });
            libraries.push(LibrarySettings {
                name: "KePub".to_string(),
                path: PathBuf::from("/mnt/onboard/.kobo/kepub"),
                ..Default::default()
            });
        }
        Settings {
            selected_library: 0,
            libraries,
            external_urls_queue: Some(PathBuf::from("bin/article_fetcher/urls.txt")),
            keyboard_layout: "English".to_string(),
            frontlight: true,
            wifi: false,
            mdns_name: "platokin".to_string(),
            inverted: false,
            sleep_cover: true,
            auto_share: false,
            rotation_lock: None,
            button_scheme: ButtonScheme::Natural,
            auto_suspend: 30.0,
            auto_power_off: 3.0,
            time_format: "%H:%M".to_string(),
            date_format: "%A, %B %-d, %Y".to_string(),
            intermissions: Intermissions {
                suspend: PathBuf::from(LOGO_SPECIAL_PATH),
                power_off: PathBuf::from(LOGO_SPECIAL_PATH),
                share: PathBuf::from(LOGO_SPECIAL_PATH),
            },
            home: HomeSettings::default(),
            reader: ReaderSettings::default(),
            import: ImportSettings::default(),
            dictionary: DictionarySettings::default(),
            news: NewsSettings::default(),
            sketch: SketchSettings::default(),
            calculator: CalculatorSettings::default(),
            sync: SyncSettings::default(),
            battery: BatterySettings::default(),
            frontlight_levels: LightLevels::default(),
            frontlight_presets: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_is_denser_than_everything_else_by_default() {
        let reader = ReaderSettings::default();
        assert_eq!(reader.font_size_for("md"), 6.5);
        assert_eq!(reader.margin_width_for("md"), 1);
        // An unnamed kind is exactly what it was before `kinds` existed.
        assert_eq!(reader.font_size_for("epub"), DEFAULT_FONT_SIZE);
        assert_eq!(reader.margin_width_for("epub"), DEFAULT_MARGIN_WIDTH);
    }

    #[test]
    fn every_default_is_reachable_from_its_menu() {
        // The bounds used to be computed from the defaults, so lowering a
        // default dragged the whole selectable range down with it -- and
        // `DEFAULT_MARGIN_WIDTH - 8` went negative once the default fell below
        // 8, which the margin menu happily offered. The menus are built by
        // walking min..=max, so what this really pins is that a default is
        // always one of the choices, and that a margin is never negative.
        let reader = ReaderSettings::default();
        assert!(reader.min_margin_width >= 0, "{}", reader.min_margin_width);
        for kind in ["md", "epub"] {
            let font_size = reader.font_size_for(kind);
            assert!(
                font_size >= reader.min_font_size && font_size <= reader.max_font_size,
                "{kind}: {font_size} outside {}..={}",
                reader.min_font_size,
                reader.max_font_size
            );
            let margin_width = reader.margin_width_for(kind);
            assert!(
                margin_width >= reader.min_margin_width && margin_width <= reader.max_margin_width,
                "{kind}: {margin_width} outside {}..={}",
                reader.min_margin_width,
                reader.max_margin_width
            );
        }
    }

    #[test]
    fn a_settings_file_without_the_section_still_gets_the_markdown_defaults() {
        // The upgrade case: every Settings.toml already on a device predates
        // `[reader.kinds]` and spells out `[reader]` in full, because Plato
        // rewrites the file on exit.
        let settings: Settings = toml::from_str(
            "\
            [reader]\n\
            font-size = 11.0\n\
            margin-width = 8\n\
        ",
        )
        .unwrap();
        assert_eq!(settings.reader.font_size_for("md"), 6.5);
        assert_eq!(settings.reader.margin_width_for("md"), 1);
    }

    #[test]
    fn a_settings_file_with_the_section_replaces_the_whole_map() {
        // Note the shape of this: `kinds` is one field, so naming *any* kind
        // in the file displaces the default map entirely. Hand-editing a file
        // that has no `[reader.kinds]` yet has to restate `md` to keep it.
        let settings: Settings = toml::from_str(
            "\
            [reader.kinds.md]\n\
            font-size = 7.25\n\
        ",
        )
        .unwrap();
        // Deliberately a size that is neither the `md` default nor
        // DEFAULT_FONT_SIZE, so the assertion can only pass by reading the
        // file.
        assert_eq!(settings.reader.font_size_for("md"), 7.25);
        // Absent within a kind that *is* named means "fall back to [reader]".
        assert_eq!(settings.reader.margin_width_for("md"), DEFAULT_MARGIN_WIDTH);
    }

    #[test]
    fn the_defaults_survive_a_round_trip_through_toml() {
        // Plato rewrites Settings.toml on exit, so a default that cannot
        // serialize is a default that silently disappears after one run.
        let written = toml::to_string(&Settings::default()).unwrap();
        assert!(written.contains("[reader.kinds.md]"), "{}", written);
        let read: Settings = toml::from_str(&written).unwrap();
        assert_eq!(read.reader.font_size_for("md"), 6.5);
        assert_eq!(read.reader.margin_width_for("md"), 1);
    }
}

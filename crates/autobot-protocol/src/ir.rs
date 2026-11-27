use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Explicit three-valued logic so missing provider data is never coerced to `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriState {
    True,
    False,
    #[default]
    Unknown,
}

impl TriState {
    pub fn from_bool(b: bool) -> Self {
        if b {
            Self::True
        } else {
            Self::False
        }
    }

    pub fn is_true(self) -> bool {
        matches!(self, Self::True)
    }

    pub fn is_false(self) -> bool {
        matches!(self, Self::False)
    }
}

/// Observation status for non-boolean properties (values, names, descriptions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PropertyStatus {
    Observed,
    #[default]
    Unknown,
    NotExposed,
    NotObserved,
    Redacted,
    Stale,
    Conflicting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyObs<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    pub status: PropertyStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl<T> PropertyObs<T> {
    pub fn observed(value: T, source: impl Into<String>) -> Self {
        Self {
            value: Some(value),
            status: PropertyStatus::Observed,
            source: Some(source.into()),
        }
    }

    pub fn redacted(source: impl Into<String>) -> Self {
        Self {
            value: None,
            status: PropertyStatus::Redacted,
            source: Some(source.into()),
        }
    }

    pub fn unknown() -> Self {
        Self {
            value: None,
            status: PropertyStatus::Unknown,
            source: None,
        }
    }

    pub fn not_exposed() -> Self {
        Self {
            value: None,
            status: PropertyStatus::NotExposed,
            source: None,
        }
    }
}

impl<T> Default for PropertyObs<T> {
    fn default() -> Self {
        Self::unknown()
    }
}

/// Short-lived, epoch- and generation-bound handle exposed to agents.
/// Serializes compactly and rejects stale reuse across rerenders or navigations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeRef {
    pub id: String,
    pub generation: u64,
    pub epoch: u64,
}

impl NodeRef {
    pub fn new(id: impl Into<String>, generation: u64, epoch: u64) -> Self {
        Self {
            id: id.into(),
            generation,
            epoch,
        }
    }

    pub fn to_token(&self) -> String {
        format!("{}@g{}.e{}", self.id, self.generation, self.epoch)
    }
}

impl fmt::Display for NodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@g{}.e{}", self.id, self.generation, self.epoch)
    }
}

impl FromStr for NodeRef {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (id, rest) = s
            .split_once("@g")
            .ok_or_else(|| format!("Invalid NodeRef '{s}': expected '<id>@g<gen>.e<epoch>'"))?;
        let (gen_str, epoch_str) = rest
            .split_once(".e")
            .ok_or_else(|| format!("Invalid NodeRef '{s}': missing '.e<epoch>'"))?;
        let generation = gen_str
            .parse::<u64>()
            .map_err(|_| format!("Invalid generation in NodeRef '{s}'"))?;
        let epoch = epoch_str
            .parse::<u64>()
            .map_err(|_| format!("Invalid epoch in NodeRef '{s}'"))?;
        if id.is_empty() {
            return Err(format!("Empty id in NodeRef '{s}'"));
        }
        Ok(Self {
            id: id.to_string(),
            generation,
            epoch,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    X11,
    AtSpi,
    ChromeDom,
    Vision,
    NativeApi,
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::X11 => "x11",
            Self::AtSpi => "at_spi",
            Self::ChromeDom => "chrome_dom",
            Self::Vision => "vision",
            Self::NativeApi => "native_api",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateSpace {
    X11RootPixels,
    ViewportCssPixels,
    SurfacePixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub coordinate_space: CoordinateSpace,
}

impl Rect {
    pub fn center(&self) -> (i32, i32) {
        (
            self.x + (self.width as i32) / 2,
            self.y + (self.height as i32) / 2,
        )
    }

    pub fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Calibrated mapping from browser ViewportCssPixels to X11RootPixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewportCalibration {
    pub window_x: i32,
    pub window_y: i32,
    pub viewport_offset_x: i32,
    pub viewport_offset_y: i32,
    pub device_pixel_ratio: f64,
}

/// Convert a browser ViewportCssPixels rect into X11RootPixels using explicit calibration metadata.
pub fn viewport_to_x11_root(rect: &Rect, cal: &ViewportCalibration) -> Result<Rect, String> {
    if rect.coordinate_space != CoordinateSpace::ViewportCssPixels {
        return Err(format!(
            "viewport_to_x11_root expects ViewportCssPixels, got {:?}",
            rect.coordinate_space
        ));
    }
    let dpr = if cal.device_pixel_ratio > 0.0 {
        cal.device_pixel_ratio
    } else {
        1.0
    };
    Ok(Rect {
        x: cal.window_x + cal.viewport_offset_x + ((rect.x as f64) * dpr).round() as i32,
        y: cal.window_y + cal.viewport_offset_y + ((rect.y as f64) * dpr).round() as i32,
        width: ((rect.width as f64) * dpr).round().max(1.0) as u32,
        height: ((rect.height as f64) * dpr).round().max(1.0) as u32,
        coordinate_space: CoordinateSpace::X11RootPixels,
    })
}

/// Derived spatial relations computed lazily from Rect geometry (never precomputed O(N^2)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialRelation {
    Inside,
    Contains,
    Above,
    Below,
    LeftOf,
    RightOf,
    Overlaps,
    Near,
    AlignedWith,
}

/// Lazily compute spatial relations of `a` relative to `b` when both share a coordinate space.
pub fn compute_spatial_relations(a: &Rect, b: &Rect) -> Vec<SpatialRelation> {
    if a.coordinate_space != b.coordinate_space || a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut rels = Vec::new();

    let overlaps = a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y;
    if overlaps {
        rels.push(SpatialRelation::Overlaps);
    }

    if a.x >= b.x && a.y >= b.y && a.right() <= b.right() && a.bottom() <= b.bottom() {
        rels.push(SpatialRelation::Inside);
    }
    if b.x >= a.x && b.y >= a.y && b.right() <= a.right() && b.bottom() <= a.bottom() {
        rels.push(SpatialRelation::Contains);
    }
    if a.bottom() <= b.y {
        rels.push(SpatialRelation::Above);
    }
    if a.y >= b.bottom() {
        rels.push(SpatialRelation::Below);
    }
    if a.right() <= b.x {
        rels.push(SpatialRelation::LeftOf);
    }
    if a.x >= b.right() {
        rels.push(SpatialRelation::RightOf);
    }

    let (acx, acy) = a.center();
    let (bcx, bcy) = b.center();
    if (acx - bcx).abs() <= 12 || (acy - bcy).abs() <= 12 {
        rels.push(SpatialRelation::AlignedWith);
    }
    let dx = (a.x - b.right()).max(b.x - a.right()).max(0);
    let dy = (a.y - b.bottom()).max(b.y - a.bottom()).max(0);
    if !overlaps && (dx * dx + dy * dy) <= 64 * 64 {
        rels.push(SpatialRelation::Near);
    }
    rels
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiRole {
    Window,
    Dialog,
    Alert,
    Panel,
    Region,
    Form,
    Navigation,
    Banner,
    Main,
    Group,
    Button,
    CheckBox,
    RadioButton,
    TextField,
    PasswordField,
    TextArea,
    ComboBox,
    Option,
    List,
    ListItem,
    Menu,
    MenuItem,
    Tab,
    TabList,
    Link,
    Image,
    Heading,
    Status,
    Table,
    Row,
    Cell,
    Canvas,
    Document,
    Iframe,
    Generic,
    Other(String),
}

impl UiRole {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Window => "window",
            Self::Dialog => "dialog",
            Self::Alert => "alert",
            Self::Panel => "panel",
            Self::Region => "region",
            Self::Form => "form",
            Self::Navigation => "navigation",
            Self::Banner => "banner",
            Self::Main => "main",
            Self::Group => "group",
            Self::Button => "button",
            Self::CheckBox => "checkbox",
            Self::RadioButton => "radio",
            Self::TextField => "textbox",
            Self::PasswordField => "password",
            Self::TextArea => "textarea",
            Self::ComboBox => "combobox",
            Self::Option => "option",
            Self::List => "list",
            Self::ListItem => "listitem",
            Self::Menu => "menu",
            Self::MenuItem => "menuitem",
            Self::Tab => "tab",
            Self::TabList => "tablist",
            Self::Link => "link",
            Self::Image => "image",
            Self::Heading => "heading",
            Self::Status => "status",
            Self::Table => "table",
            Self::Row => "row",
            Self::Cell => "cell",
            Self::Canvas => "canvas",
            Self::Document => "document",
            Self::Iframe => "iframe",
            Self::Generic => "generic",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn from_loose_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "window" | "frame" => Self::Window,
            "dialog" | "alertdialog" => Self::Dialog,
            "alert" => Self::Alert,
            "panel" | "filler" => Self::Panel,
            "region" | "section" => Self::Region,
            "form" => Self::Form,
            "navigation" | "nav" => Self::Navigation,
            "banner" | "header" => Self::Banner,
            "main" => Self::Main,
            "group" => Self::Group,
            "button" | "pushbutton" | "push_button" | "push button" => Self::Button,
            "checkbox" | "check_box" | "check box" => Self::CheckBox,
            "radio" | "radiobutton" | "radio_button" | "radio button" => Self::RadioButton,
            "textbox" | "textfield" | "text_field" | "text" | "entry" | "email" | "search" => {
                Self::TextField
            }
            "password" | "password_text" | "password text" => Self::PasswordField,
            "textarea" | "text_area" => Self::TextArea,
            "combobox" | "combo_box" | "combo box" | "select" => Self::ComboBox,
            "option" => Self::Option,
            "list" => Self::List,
            "listitem" | "list_item" => Self::ListItem,
            "menu" => Self::Menu,
            "menuitem" | "menu_item" => Self::MenuItem,
            "tab" | "page_tab" => Self::Tab,
            "tablist" | "page_tab_list" => Self::TabList,
            "link" => Self::Link,
            "image" | "img" => Self::Image,
            "heading" => Self::Heading,
            "status" | "statusbar" | "label" => Self::Status,
            "table" => Self::Table,
            "row" => Self::Row,
            "cell" => Self::Cell,
            "canvas" => Self::Canvas,
            "document" | "document_web" => Self::Document,
            "iframe" => Self::Iframe,
            "generic" => Self::Generic,
            other => Self::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Activate,
    Focus,
    SetValue,
    SetChecked,
    SelectOption,
    TypeText,
    Scroll,
    Expand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NodeState {
    pub visible: TriState,
    pub enabled: TriState,
    pub focused: TriState,
    pub checked: TriState,
    pub selected: TriState,
    pub expanded: TriState,
    pub busy: TriState,
    pub modal: TriState,
    pub occluded: TriState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceFreshness {
    Fresh,
    Cached,
    Stale,
}

/// Layer B Evidence Envelope: provenance & staleness metadata attached to every observed object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceEnvelope {
    pub observation_id: String,
    pub provider: ProviderKind,
    pub provider_session: String,
    pub source_object_id: String,
    pub surface_id: String,
    pub epoch: u64,
    pub sequence: u64,
    pub observed_at_monotonic_ns: u64,
    pub freshness: EvidenceFreshness,
    pub evidence_source: String,
}

/// Reserved hook for v0.2 vision detections (evidence, not manufactured truth).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualMeta {
    pub frame_id: String,
    pub confidence: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop_rect: Option<Rect>,
}

/// On-demand visual evidence reference (`ui view`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualRef {
    pub frame_id: String,
    pub surface_id: String,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub annotated: bool,
    pub observed_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiNode {
    pub r#ref: NodeRef,
    pub surface_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<NodeRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<NodeRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landmark: Option<String>,
    pub role: UiRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub value: PropertyObs<String>,
    pub state: NodeState,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Internal runtime geometry; omitted from default model-facing projections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Rect>,
    pub sensitive: bool,
    pub evidence: EvidenceEnvelope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual: Option<VisualMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Window,
    BrowserTab,
    Iframe,
    Dialog,
    Panel,
    Canvas,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSurface {
    pub id: String,
    pub kind: SurfaceKind,
    pub title: String,
    pub app_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub provider: ProviderKind,
    pub epoch: u64,
    pub is_active_window: TriState,
    pub has_keyboard_focus: TriState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
    pub stale: bool,
    pub observed_sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    ParentOf,
    LabelledBy,
    DescribedBy,
    Controls,
    PopupFor,
    ModalFor,
    OccludedBy,
    ConnectedTo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiRelation {
    pub from: NodeRef,
    pub to: NodeRef,
    pub kind: RelationKind,
    pub evidence_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SemanticLocator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<UiRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub exact_name: bool,
    #[serde(default)]
    pub require_visible: bool,
    #[serde(default)]
    pub require_enabled: bool,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
}

fn default_true() -> bool {
    true
}

fn default_max_results() -> usize {
    10
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub schema: String,
    pub session_id: String,
    pub sequence: u64,
    pub observed_at: String,
    pub surfaces: Vec<UiSurface>,
    pub nodes: Vec<UiNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<UiRelation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

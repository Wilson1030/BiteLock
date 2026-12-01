//! Read-only inputs and deterministic decisions for local runner dispatch.

use crate::policy::{compile_globset, is_immutable_protected_path};
use globset::GlobSet;
use serde::{Deserialize, Deserializer};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RoutingError {
    Invalid(String),
    Unsafe(String),
}

impl fmt::Display for RoutingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) | Self::Unsafe(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RoutingError {}

type Result<T> = std::result::Result<T, RoutingError>;

fn io_error(path: &Path, error: io::Error) -> RoutingError {
    RoutingError::Invalid(format!("{}: {error}", path.display()))
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RoutingMode {
    #[default]
    UserLocked,
    Orchestrator,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tier {
    Fast,
    Standard,
    Heavy,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Capability {
    Worker,
    Scout,
    Check,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Runner {
    pub id: String,
    pub cmd: String,
    pub args: Vec<String>,
    pub tier: Tier,
    pub capabilities: Vec<Capability>,
    pub write_access: bool,
    pub allow_orchestrator_select: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunnerConfig {
    #[serde(rename = "version")]
    _version: String,
    #[serde(default)]
    pub routing_mode: RoutingMode,
    #[serde(default, deserialize_with = "present_string")]
    pub default_worker: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    pub scout: Option<String>,
    #[serde(default = "one")]
    pub max_parallel_workers: u32,
    #[serde(default = "default_timeout")]
    pub worker_timeout_sec: u32,
    #[serde(default = "one")]
    pub max_self_heal_retries: u32,
    runners: Vec<Runner>,
}

fn present_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn one() -> u32 {
    1
}

fn default_timeout() -> u32 {
    600
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyConfig {
    version: String,
    runners: Vec<LegacyRunner>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRunner {
    name: String,
    program: String,
    args: Vec<String>,
}

fn parse_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|error| RoutingError::Invalid(error.to_string()))
}

impl RunnerConfig {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let json: serde_json::Value = parse_json(bytes)?;
        let version = json
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                RoutingError::Invalid("expected a runner config version string".into())
            })?;
        if !json
            .get("runners")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|entries| entries.iter().all(serde_json::Value::is_object))
        {
            return Err(RoutingError::Invalid(
                "expected an array of runner objects".into(),
            ));
        }
        // Re-read the original JSON so duplicate keys cannot be lost in the shape check above.
        let config = match version {
            "0.2" => parse_json(bytes)?,
            "0.2-draft" => {
                let legacy: LegacyConfig = parse_json(bytes)?;
                Self {
                    _version: legacy.version,
                    routing_mode: RoutingMode::UserLocked,
                    default_worker: None,
                    scout: None,
                    max_parallel_workers: one(),
                    worker_timeout_sec: default_timeout(),
                    max_self_heal_retries: one(),
                    runners: legacy.runners.into_iter().map(Runner::from).collect(),
                }
            }
            version => {
                return Err(RoutingError::Invalid(format!(
                    "unsupported runner config version {version:?}"
                )))
            }
        };
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        for (field, value, min, max) in [
            ("max_parallel_workers", self.max_parallel_workers, 1, 32),
            ("worker_timeout_sec", self.worker_timeout_sec, 1, 86_400),
            ("max_self_heal_retries", self.max_self_heal_retries, 0, 1),
        ] {
            if !(min..=max).contains(&value) {
                return Err(RoutingError::Invalid(format!(
                    "{field} must be between {min} and {max}"
                )));
            }
        }
        let mut ids = BTreeSet::new();
        for runner in &self.runners {
            runner.validate()?;
            if !ids.insert(&runner.id) {
                return Err(RoutingError::Invalid(format!(
                    "duplicate runner id {:?}",
                    runner.id
                )));
            }
        }
        if let Some(id) = &self.default_worker {
            self.require(id, Capability::Worker)?;
        }
        if let Some(id) = &self.scout {
            self.require(id, Capability::Scout)?;
        }
        Ok(())
    }

    pub(crate) fn runner(&self, id: &str) -> Option<&Runner> {
        self.runners.iter().find(|runner| runner.id == id)
    }

    fn require(&self, id: &str, capability: Capability) -> Result<&Runner> {
        let runner = self
            .runner(id)
            .ok_or_else(|| RoutingError::Invalid(format!("unknown runner {id:?}")))?;
        if !runner.capabilities.contains(&capability) {
            return Err(RoutingError::Invalid(format!(
                "runner {id:?} lacks {capability:?} capability"
            )));
        }
        Ok(runner)
    }

    pub(crate) fn load(root: &Path) -> Result<Self> {
        const CONFIG: &str = ".bitelock/runners.json";
        let path = existing_path(root, CONFIG, false)?
            .ok_or_else(|| RoutingError::Invalid(format!("missing {CONFIG}")))?;
        let bytes = fs::read(&path).map_err(|error| io_error(&path, error))?;
        Self::parse(&bytes).map_err(|error| RoutingError::Invalid(format!("{CONFIG}: {error}")))
    }
}

impl From<LegacyRunner> for Runner {
    fn from(legacy: LegacyRunner) -> Self {
        Self {
            id: legacy.name,
            cmd: legacy.program,
            args: legacy.args,
            tier: Tier::Standard,
            capabilities: vec![Capability::Check],
            write_access: false,
            allow_orchestrator_select: false,
        }
    }
}

impl Runner {
    fn validate(&self) -> Result<()> {
        let invalid =
            |field| RoutingError::Invalid(format!("invalid {field} for runner {:?}", self.id));
        if !valid_runner_id(&self.id) {
            return Err(invalid("id"));
        }
        if !valid_command(&self.cmd) {
            return Err(invalid("cmd"));
        }
        if self.args.iter().any(|arg| arg.contains('\0')) {
            return Err(invalid("args"));
        }
        let capabilities: BTreeSet<_> = self.capabilities.iter().collect();
        let worker = capabilities.contains(&Capability::Worker);
        let scout = capabilities.contains(&Capability::Scout);
        if capabilities.is_empty()
            || capabilities.len() != self.capabilities.len()
            || (worker && !self.write_access)
            || (scout && self.write_access)
            || (!worker && self.allow_orchestrator_select)
        {
            return Err(invalid(
                "capabilities, write_access or allow_orchestrator_select",
            ));
        }
        Ok(())
    }
}

fn valid_runner_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 64
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn valid_command(command: &str) -> bool {
    let path = Path::new(command);
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if command.trim().is_empty()
        || command.contains('\0')
        || command
            .rsplit(if cfg!(windows) {
                &['/', '\\'][..]
            } else {
                &['/'][..]
            })
            .next()
            != Some(name)
    {
        return false;
    }
    if cfg!(windows) && (windows_alias(name) || name.contains([':', '*', '?', '<', '>', '"', '|']))
    {
        return false;
    }
    #[cfg(windows)]
    if matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::DeviceNS(_)))
    {
        return false;
    }
    let name_lower = name.to_ascii_lowercase();
    !name_lower.ends_with(".bat")
        && !name_lower.ends_with(".cmd")
        && (path.is_absolute() || (name == command && !command.contains(['/', '\\', ':'])))
}

#[derive(Debug)]
pub(crate) struct Task {
    pub id: String,
    pub title: String,
    pub runner: Option<String>,
    pub routing_reason: Option<String>,
    pub scope_files: Vec<String>,
}

fn valid_task_id(id: &str) -> bool {
    matches!(id.as_bytes(), [b'T', b'0'..=b'9', b'0'..=b'9'])
}

pub(crate) fn parse_task(filename: &str, markdown: &str) -> Result<Option<Task>> {
    let Some(id) = filename.strip_suffix(".md").filter(|id| valid_task_id(id)) else {
        return Ok(None);
    };
    let mut lines = markdown.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("---") {
        return Ok(None);
    }
    let header: Vec<_> = lines.by_ref().take_while(|line| *line != "---").collect();
    let invalid = |message| RoutingError::Invalid(format!("{filename}: {message}"));
    let mut opted_in = false;
    for value in header.iter().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "dispatch").then(|| value.trim())
    }) {
        match value {
            "true" => opted_in = true,
            "false" => {}
            _ => return Err(invalid("dispatch must be true or false")),
        }
    }
    if !opted_in {
        return Ok(None);
    }
    let fields = task_fields(&header).map_err(invalid)?;
    let title = first_h1(lines).ok_or_else(|| invalid("expected an H1 after frontmatter"))?;
    let scope = fields
        .get("scope_files")
        .ok_or_else(|| invalid("missing scope_files"))?;
    let scope_files: Vec<String> = parse_json(scope.as_bytes())
        .map_err(|error| RoutingError::Invalid(format!("{filename}: scope_files: {error}")))?;
    validate_scope_syntax(id, &scope_files)?;
    let text = |key| match fields.get(key) {
        Some(value) if value.starts_with('"') => parse_json(value.as_bytes())
            .map(Some)
            .map_err(|error| RoutingError::Invalid(format!("{filename}: {key}: {error}"))),
        value => Ok(value.map(|value| value.to_string())),
    };
    Ok(Some(Task {
        id: id.to_owned(),
        title,
        runner: text("runner")?,
        routing_reason: text("routing_reason")?,
        scope_files,
    }))
}

fn task_fields<'a>(
    header: &[&'a str],
) -> std::result::Result<BTreeMap<&'a str, &'a str>, &'static str> {
    let mut fields = BTreeMap::new();
    for line in header {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(':').ok_or("expected a single-line field")?;
        let key = key.trim_end();
        if !matches!(
            key,
            "dispatch" | "runner" | "routing_reason" | "scope_files"
        ) {
            return Err("unsupported frontmatter field");
        }
        if fields.insert(key, value.trim()).is_some() {
            return Err("repeated frontmatter field");
        }
    }
    Ok(fields)
}

// CHANGED: Recognize H1s at the document block boundary, then keep the title's source text.
fn first_h1<'a>(mut lines: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut paragraph = Vec::new();
    let mut container: Option<TitleContainer> = None;
    while let Some(raw) = lines.next() {
        let indent = indent_width(raw, 0);
        let line = raw.trim_start_matches([' ', '\t']);
        if container
            .as_mut()
            .is_some_and(|active| active.continues(line, indent))
        {
            continue;
        }
        container = None;
        match title_block(line, indent, !paragraph.is_empty()) {
            TitleBlock::Paragraph => {
                paragraph.push(line.trim_end());
                continue;
            }
            TitleBlock::Atx(Some(title)) => return Some(title.to_owned()),
            TitleBlock::Setext(true) => return Some(paragraph.join(" ")),
            TitleBlock::Html(end) if !end.matches(line) => {
                lines.by_ref().find(|line| end.matches(line));
            }
            TitleBlock::Fence(marker, width) => {
                lines.by_ref().find(|raw| {
                    let line = raw.trim_start_matches(' ');
                    let count = line.bytes().take_while(|byte| *byte == marker).count();
                    raw.len() - line.len() <= 3
                        && count >= width
                        && line[count..].trim_matches([' ', '\t']).is_empty()
                });
            }
            TitleBlock::Container(width, content) => {
                container = Some(TitleContainer::new(width, content));
            }
            _ => {}
        }
        paragraph.clear();
    }
    None
}

// CHANGED: Block openers are checked in CommonMark precedence order.
enum TitleBlock<'a> {
    Blank,
    Paragraph,
    Other,
    Atx(Option<&'a str>),
    Setext(bool),
    Fence(u8, usize),
    Html(HtmlEnd),
    Container(Option<usize>, &'a str),
}

fn title_block(line: &str, indent: usize, paragraph: bool) -> TitleBlock<'_> {
    let text = line.trim_end_matches([' ', '\t']);
    let Some(marker) = text.bytes().next() else {
        return TitleBlock::Blank;
    };
    if indent >= 4 {
        return if paragraph {
            TitleBlock::Paragraph
        } else {
            TitleBlock::Other
        };
    }
    let width = text.bytes().take_while(|byte| *byte == marker).count();
    match marker {
        b'#' if width <= 6 && (width == text.len() || text[width..].starts_with([' ', '\t'])) => {
            return TitleBlock::Atx((width == 1).then(|| atx_h1(text)).flatten());
        }
        b'-' | b'=' if paragraph && width == text.len() => {
            return TitleBlock::Setext(marker == b'=');
        }
        b'\x60' | b'~' if width >= 3 && (marker == b'~' || !text[width..].contains('\x60')) => {
            return TitleBlock::Fence(marker, width);
        }
        b'<' => {
            if let Some(end) = html_block(text, paragraph) {
                return TitleBlock::Html(end);
            }
        }
        b'-' | b'*' | b'_' if thematic_break(text, marker) => return TitleBlock::Other,
        _ => {}
    }
    if let Some(content) = line.strip_prefix('>') {
        let content = content.strip_prefix([' ', '\t']).unwrap_or(content);
        return TitleBlock::Container(None, content);
    }
    if let Some((width, content)) = list_item(line, indent, paragraph) {
        return TitleBlock::Container(Some(width), content);
    }
    TitleBlock::Paragraph
}

fn thematic_break(line: &str, marker: u8) -> bool {
    let mut markers = 0;
    for byte in line.bytes() {
        if byte == marker {
            markers += 1;
        } else if !matches!(byte, b' ' | b'\t') {
            return false;
        }
    }
    markers >= 3
}

fn indent_width(line: &str, start: usize) -> usize {
    line.bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .fold(start, |column, byte| {
            column + if byte == b' ' { 1 } else { 4 - column % 4 }
        })
        - start
}

// CHANGED: Keep list and quote content out of the task document's title.
struct TitleContainer {
    list_indent: Option<usize>,
    lazy: bool,
}

impl TitleContainer {
    fn new(list_indent: Option<usize>, content: &str) -> Self {
        Self {
            list_indent,
            lazy: Self::paragraph(
                content.trim_start_matches([' ', '\t']),
                indent_width(content, 0),
                false,
            ),
        }
    }

    fn paragraph(line: &str, indent: usize, continuing: bool) -> bool {
        matches!(
            title_block(line, indent, continuing),
            TitleBlock::Paragraph | TitleBlock::Setext(true)
        )
    }

    fn continues(&mut self, line: &str, indent: usize) -> bool {
        if let Some(width) = self.list_indent {
            if indent >= width || line.is_empty() {
                self.lazy = Self::paragraph(line, indent.saturating_sub(width), self.lazy);
                return true;
            }
        }
        self.lazy && Self::paragraph(line, indent, true)
    }
}

fn list_item(line: &str, indent: usize, paragraph: bool) -> Option<(usize, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let marker = match (digits, line.as_bytes().get(digits)) {
        (0, Some(b'-' | b'+' | b'*')) => 1,
        (1..=9, Some(b'.' | b')')) if !paragraph || &line[..digits] == "1" => digits + 1,
        _ => return None,
    };
    let rest = &line[marker..];
    let content = rest.trim_start_matches([' ', '\t']);
    if (paragraph && content.is_empty()) || (!rest.is_empty() && rest.len() == content.len()) {
        return None;
    }
    let column = indent + marker;
    let padding = indent_width(rest, column);
    if (1..=4).contains(&padding) {
        Some((column + padding, content))
    } else {
        Some((column + 1, rest.strip_prefix(' ').unwrap_or(rest)))
    }
}

// CHANGED: HTML blocks have seven opener types and two styles of termination.
enum HtmlEnd {
    Blank,
    Literal(&'static str),
    RawTag,
}

impl HtmlEnd {
    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Blank => line.trim_matches([' ', '\t']).is_empty(),
            Self::Literal(end) => line.contains(end),
            Self::RawTag => ["</script>", "</pre>", "</style>", "</textarea>"]
                .iter()
                .any(|end| {
                    line.as_bytes()
                        .windows(end.len())
                        .any(|part| part.eq_ignore_ascii_case(end.as_bytes()))
                }),
        }
    }
}

fn html_block(line: &str, paragraph: bool) -> Option<HtmlEnd> {
    const RAW_TAGS: [&str; 4] = ["script", "pre", "style", "textarea"];
    const BLOCK_TAGS: &str = concat!(
        "address article aside base basefont blockquote body caption center col colgroup ",
        "dd details dialog dir div dl dt fieldset figcaption figure footer form frame frameset ",
        "h1 h2 h3 h4 h5 h6 head header hr html iframe legend li link main menu menuitem nav ",
        "noframes ol optgroup option p param search section source summary table tbody td tfoot th ",
        "thead title tr track ul"
    );
    // Type 7 recognizes a complete CommonMark HTML tag on a line outside a paragraph.
    static COMPLETE_TAG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"\A(?:<[A-Za-z][A-Za-z0-9-]*(?:[ \t]+[A-Za-z_:][A-Za-z0-9:._-]*"#,
            r#"(?:[ \t]*=[ \t]*(?:[^"'=<>`\x00-\x20]+|'[^']*'|"[^"]*"))?)*[ \t]*/?>"#,
            r"|</[A-Za-z][A-Za-z0-9-]*[ \t]*>)\z",
        ))
        .expect("valid CommonMark tag grammar")
    });
    for (start, end) in [("<!--", "-->"), ("<?", "?>"), ("<![CDATA[", "]]>")] {
        if line.starts_with(start) {
            return Some(HtmlEnd::Literal(end));
        }
    }
    if line.starts_with("<!") && line.as_bytes().get(2).is_some_and(u8::is_ascii_alphabetic) {
        return Some(HtmlEnd::Literal(">"));
    }
    let tag = &line[1..];
    let name_and_rest = tag.strip_prefix('/').unwrap_or(tag);
    let length = name_and_rest
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    let (name, rest) = name_and_rest.split_at(length);
    let boundary = rest.is_empty() || rest.starts_with([' ', '\t', '>']);
    let matches_name = |tag: &str| tag.eq_ignore_ascii_case(name);
    if !tag.starts_with('/') && boundary && RAW_TAGS.into_iter().any(matches_name) {
        return Some(HtmlEnd::RawTag);
    }
    ((boundary || rest.starts_with("/>")) && BLOCK_TAGS.split_ascii_whitespace().any(matches_name)
        || (!paragraph && COMPLETE_TAG.is_match(line)))
    .then_some(HtmlEnd::Blank)
}

fn atx_h1(line: &str) -> Option<&str> {
    let title = line[1..].trim();
    let text = title.trim_end_matches('#');
    if text.is_empty() {
        None
    } else if text.ends_with([' ', '\t']) {
        Some(text.trim_end())
    } else {
        Some(title)
    }
}

fn windows_alias(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let device_suffix = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    part.ends_with([' ', '.'])
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || device_suffix.is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
        || part
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
}

fn validate_scope_syntax(id: &str, scope_files: &[String]) -> Result<()> {
    if scope_files.is_empty() {
        return Err(RoutingError::Invalid(format!(
            "{id}: scope_files must be nonempty"
        )));
    }
    let mut paths = BTreeSet::new();
    for path in scope_files {
        if path.split('/').any(|part| {
            part.trim().is_empty()
                || part.chars().any(char::is_control)
                || part.contains(['\\', ':', '*', '?', '[', ']', '{', '}', '<', '>', '"', '|'])
                || windows_alias(part)
        }) {
            return Err(RoutingError::Invalid(format!(
                "{id}: invalid scope path {path:?}"
            )));
        }
        if !paths.insert(path.to_ascii_lowercase()) {
            return Err(RoutingError::Invalid(format!(
                "{id}: repeated scope path {path:?}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn repo_root(start: &Path) -> Result<PathBuf> {
    let start = start
        .canonicalize()
        .map_err(|error| io_error(start, error))?;
    for directory in start.ancestors() {
        let marker = directory.join(".git");
        match fs::symlink_metadata(&marker) {
            Ok(metadata) if !is_link(&metadata) && (metadata.is_file() || metadata.is_dir()) => {
                return Ok(directory.to_path_buf());
            }
            Ok(_) => {
                return Err(RoutingError::Unsafe(format!(
                    "unsafe Git marker {marker:?}"
                )))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&marker, error)),
        }
    }
    Err(RoutingError::Invalid(format!(
        "no Git marker above {start:?}"
    )))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

// Resolve each component without following links. A lone case match is enough
// to check safety and detect collisions independently of the host filesystem.
fn existing_path(root: &Path, relative: &str, directory: bool) -> Result<Option<PathBuf>> {
    let mut parent = root.to_path_buf();
    let mut components = relative.split('/').peekable();
    while let Some(component) = components.next() {
        let Some(path) = find_component(&parent, component)? else {
            return Ok(None);
        };
        let metadata = fs::symlink_metadata(&path).map_err(|error| io_error(&path, error))?;
        let want_dir = components.peek().is_some() || directory;
        if is_link(&metadata) || !(want_dir && metadata.is_dir() || !want_dir && metadata.is_file())
        {
            return Err(RoutingError::Unsafe(format!(
                "unsafe path component {path:?}"
            )));
        }
        parent = path;
    }
    Ok(Some(parent))
}

fn find_component(parent: &Path, component: &str) -> Result<Option<PathBuf>> {
    let mut found = None;
    for entry in fs::read_dir(parent).map_err(|error| io_error(parent, error))? {
        let entry = entry.map_err(|error| io_error(parent, error))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(component))
        {
            if found.is_some() {
                return Err(RoutingError::Unsafe(format!(
                    "ambiguous spelling for {:?}",
                    parent.join(component)
                )));
            }
            found = Some(entry.path());
        }
    }
    if found.is_none() {
        let path = parent.join(component);
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(RoutingError::Unsafe(format!("filesystem alias {path:?}"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&path, error)),
        }
    }
    Ok(found)
}

pub(crate) fn load_tasks(root: &Path, protected_patterns: &[String]) -> Result<Vec<Task>> {
    let Some(directory) = existing_path(root, ".project/tasks", true)? else {
        return Ok(Vec::new());
    };
    let mut files = BTreeSet::new();
    for entry in fs::read_dir(&directory).map_err(|error| io_error(&directory, error))? {
        let entry = entry.map_err(|error| io_error(&directory, error))?;
        if let Ok(name) = entry.file_name().into_string() {
            if name.strip_suffix(".md").is_some_and(valid_task_id) {
                files.insert(name);
            }
        }
    }
    let patterns: Vec<_> = protected_patterns
        .iter()
        .cloned()
        .chain(protected_patterns.iter().map(|s| s.to_ascii_lowercase()))
        .collect();
    let protected =
        compile_globset(&patterns).map_err(|error| RoutingError::Invalid(error.to_string()))?;
    let mut tasks = Vec::new();
    for filename in files {
        let relative = format!(".project/tasks/{filename}");
        let path = existing_path(root, &relative, false)?
            .ok_or_else(|| RoutingError::Invalid(format!("task disappeared: {relative}")))?;
        let markdown = fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        if let Some(task) = parse_task(&filename, &markdown)? {
            for scope in &task.scope_files {
                validate_scope_path(root, scope, &protected)?;
            }
            tasks.push(task);
        }
    }
    Ok(tasks)
}

fn validate_scope_path(root: &Path, relative: &str, protected: &GlobSet) -> Result<()> {
    let folded = relative.to_ascii_lowercase();
    let forbidden =
        || RoutingError::Unsafe(format!("protected or managed scope path {relative:?}"));
    if is_immutable_protected_path(&folded)
        || folded.split('/').any(|part| part == ".git")
        || [
            ".project/tasks",
            ".project/logs",
            ".project/03_evidence",
            ".project/.verified_receipt.json",
            ".project/verify_commands.json",
        ]
        .iter()
        .any(|path| {
            folded == *path
                || folded
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        || protected.is_match(relative)
        || protected.is_match(&folded)
    {
        return Err(forbidden());
    }
    if let Some(path) = existing_path(root, relative, false)? {
        if has_managed_marker(&path, &folded)? {
            return Err(forbidden());
        }
    }
    Ok(())
}

fn has_managed_marker(path: &Path, relative: &str) -> Result<bool> {
    use crate::adapters::{BEGIN_MARKER, MANAGED_HEADER_PREFIX};
    let file = fs::File::open(path).map_err(|error| io_error(path, error))?;
    let mut reader = BufReader::new(file);
    let first = reader.fill_buf().map_err(|error| io_error(path, error))?;
    if first.starts_with(MANAGED_HEADER_PREFIX.as_bytes()) {
        return Ok(true);
    }
    // Thin adapters are Markdown/rules files and may place their block after user content.
    if !matches!(
        relative,
        "agents.md" | "claude.md" | ".agent/rules/bitelock.md" | ".cursor/rules/bitelock.mdc"
    ) {
        return Ok(false);
    }
    let mut line = Vec::new();
    while reader
        .read_until(b'\n', &mut line)
        .map_err(|error| io_error(path, error))?
        != 0
    {
        if line
            .windows(BEGIN_MARKER.len())
            .any(|marker| marker == BEGIN_MARKER.as_bytes())
        {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Map,
    Worker,
    UserLocked,
    Orchestrator,
    Fallback,
}

impl Decision {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Worker => "worker",
            Self::UserLocked => "user_locked",
            Self::Orchestrator => "orchestrator",
            Self::Fallback => "fallback",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Route<'a> {
    pub task: &'a Task,
    pub runner: &'a Runner,
    pub decision: Decision,
    pub reason: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScopeConflict<'a> {
    pub path: String,
    pub task_ids: Vec<&'a str>,
}

#[derive(Debug)]
pub(crate) struct RoutePlan<'a> {
    pub routes: Vec<Route<'a>>,
    pub conflicts: Vec<ScopeConflict<'a>>,
}

pub(crate) fn plan<'a>(
    config: &'a RunnerConfig,
    tasks: &'a [Task],
    worker: Option<&str>,
    mappings: &[&str],
) -> Result<RoutePlan<'a>> {
    let mut selected = BTreeMap::new();
    for task in tasks {
        if selected.insert(task.id.as_str(), task).is_some() {
            return Err(RoutingError::Invalid(format!(
                "duplicate selected task {}",
                task.id
            )));
        }
    }
    let mapped = task_mappings(mappings, &selected)?;
    let mut routes = Vec::new();
    let mut scopes: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (id, task) in selected {
        routes.push(select_route(config, task, worker, mapped.get(id).copied())?);
        for path in &task.scope_files {
            scopes
                .entry(path.to_ascii_lowercase())
                .or_default()
                .push(id);
        }
    }
    let conflicts = scopes
        .into_iter()
        .filter(|(_, task_ids)| task_ids.len() > 1)
        .map(|(path, task_ids)| ScopeConflict { path, task_ids })
        .collect();
    Ok(RoutePlan { routes, conflicts })
}

fn task_mappings<'a>(
    mappings: &[&'a str],
    selected: &BTreeMap<&str, &Task>,
) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut mapped = BTreeMap::new();
    for entry in mappings.iter().flat_map(|mapping| mapping.split(',')) {
        let (task, runner) = entry
            .split_once('=')
            .ok_or_else(|| RoutingError::Invalid(format!("invalid task mapping {entry:?}")))?;
        if !selected.contains_key(task) {
            return Err(RoutingError::Invalid(format!(
                "mapping task {task:?} is not selected"
            )));
        }
        if mapped.insert(task, runner).is_some() {
            return Err(RoutingError::Invalid(format!(
                "duplicate mapping for {task}"
            )));
        }
    }
    Ok(mapped)
}

fn select_route<'a>(
    config: &'a RunnerConfig,
    task: &'a Task,
    worker: Option<&str>,
    mapped: Option<&str>,
) -> Result<Route<'a>> {
    let default = || {
        config.default_worker.as_deref().ok_or_else(|| {
            RoutingError::Invalid(format!("{}: no default_worker configured", task.id))
        })
    };
    let (id, decision) = if let Some(id) = mapped {
        (id, Decision::Map)
    } else if let Some(id) = worker {
        (id, Decision::Worker)
    } else if config.routing_mode == RoutingMode::UserLocked {
        (default()?, Decision::UserLocked)
    } else if let Some(id) = task.runner.as_deref() {
        (id, Decision::Orchestrator)
    } else {
        (default()?, Decision::Fallback)
    };
    let runner = config
        .require(id, Capability::Worker)
        .map_err(|error| RoutingError::Invalid(format!("{}: {error}", task.id)))?;
    if decision == Decision::Orchestrator && !runner.allow_orchestrator_select {
        return Err(RoutingError::Invalid(format!(
            "{}: runner {id:?} has not opted into orchestrator selection",
            task.id
        )));
    }
    let reason = match decision {
        Decision::Map => "per-task CLI mapping",
        Decision::Worker => "global CLI worker",
        Decision::UserLocked => "user-locked default worker",
        Decision::Fallback => "warning: no task runner preference; using default_worker",
        Decision::Orchestrator => task
            .routing_reason
            .as_deref()
            .filter(|reason| !reason.trim().is_empty())
            .ok_or_else(|| {
                RoutingError::Invalid(format!("{}: routing_reason is required", task.id))
            })?,
    };
    Ok(Route {
        task,
        runner,
        decision,
        reason,
    })
}

pub(crate) fn display_field(field: &str) -> String {
    let mut escaped = String::new();
    for ch in field.chars() {
        match ch {
            '\\' | '|' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            ch if ch.is_control() => escaped.extend(ch.escape_default()),
            ch => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const LEGACY: &[u8] = br#"{
        "version": "0.2-draft",
        "runners": [
            {"name":"cargo-test","program":"cargo","args":["test"]},
            {"name":"cargo-clippy","program":"cargo","args":["clippy","--all-targets","--","-D","warnings"]},
            {"name":"pytest","program":"pytest","args":["-q"]},
            {"name":"npm-test","program":"npm","args":["test"]}
        ]
    }"#;

    fn config_json() -> Value {
        let worker = |id, permit| {
            json!({
                "id": id, "cmd": "local-worker", "args": ["one argument; (literal)", ""],
                "tier": "standard", "capabilities": ["worker"], "write_access": true,
                "allow_orchestrator_select": permit
            })
        };
        json!({
            "version": "0.2", "routing_mode": "orchestrator",
            "default_worker": "operator", "scout": "scout",
            "max_parallel_workers": 2, "worker_timeout_sec": 60, "max_self_heal_retries": 0,
            "runners": [worker("operator", false), worker("delegate", true), {
                "id": "scout", "cmd": "local-scout", "args": [], "tier": "fast",
                "capabilities": ["scout", "check"], "write_access": false,
                "allow_orchestrator_select": false
            }]
        })
    }

    fn task(id: &str, preference: &str, scopes: &str) -> Task {
        parse_task(
            &format!("{id}.md"),
            &format!("---\ndispatch: true\n{preference}scope_files: {scopes}\n---\n# Title"),
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn parses_legacy_entries_as_check_only_and_keeps_defaults() {
        let config = RunnerConfig::parse(LEGACY).unwrap();
        assert_eq!(config.routing_mode, RoutingMode::UserLocked);
        assert_eq!(
            (
                config.max_parallel_workers,
                config.worker_timeout_sec,
                config.max_self_heal_retries
            ),
            (1, 600, 1)
        );
        assert!(config.default_worker.is_none() && config.scout.is_none());
        for (id, cmd, args) in [
            ("cargo-test", "cargo", &["test"][..]),
            (
                "cargo-clippy",
                "cargo",
                &["clippy", "--all-targets", "--", "-D", "warnings"][..],
            ),
            ("pytest", "pytest", &["-q"][..]),
            ("npm-test", "npm", &["test"][..]),
        ] {
            let runner = config.runner(id).unwrap();
            assert_eq!(runner.cmd, cmd);
            assert_eq!(runner.args, args);
            assert_eq!(runner.tier, Tier::Standard);
            assert_eq!(runner.capabilities, [Capability::Check]);
            assert!(!runner.write_access && !runner.allow_orchestrator_select);
            assert!(config.require(id, Capability::Worker).is_err());
            assert!(config.require(id, Capability::Scout).is_err());
        }
        assert!(plan(&config, &[], None, &[]).unwrap().routes.is_empty());
        let tasks = [task("T01", "", r#"["src/a.rs"]"#)];
        assert!(plan(&config, &tasks, None, &[]).is_err());
    }

    #[test]
    fn rejects_malformed_config_and_preserves_literal_arguments() {
        let original = config_json();
        let config = RunnerConfig::parse(original.to_string().as_bytes()).unwrap();
        assert_eq!(
            config.runner("delegate").unwrap().args,
            ["one argument; (literal)", ""]
        );
        let changes = [
            ("/max_parallel_workers", json!(0)),
            ("/worker_timeout_sec", json!(86_401)),
            ("/max_self_heal_retries", json!(2)),
            ("/max_self_heal_retries", json!(0.0)),
            ("/default_worker", json!("scout")),
            ("/scout", json!("delegate")),
            ("/scout", Value::Null),
            ("/routing_mode", json!("auto")),
            ("/runners/0/id", json!("delegate")),
            ("/runners/0/id", json!("Invalid")),
            ("/runners/0/cmd", json!("./relative")),
            ("/runners/0/cmd", json!("job.CmD")),
            ("/runners/0/args", json!(["a\u{0}b"])),
            ("/runners/0/capabilities", json!(["worker", "worker"])),
            ("/runners/0/capabilities", json!(["worker", "scout"])),
            ("/runners/0/write_access", json!(false)),
            ("/runners/2/allow_orchestrator_select", json!(true)),
            (
                "/runners/0",
                json!(["operator", "app", [], "standard", ["worker"], true, false]),
            ),
        ];
        for (pointer, value) in changes {
            let mut invalid = original.clone();
            *invalid.pointer_mut(pointer).unwrap_or_else(|| {
                panic!("invalid test pointer {pointer}");
            }) = value;
            assert!(
                RunnerConfig::parse(invalid.to_string().as_bytes()).is_err(),
                "{pointer}: {invalid}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_unknown_and_missing_schema_members() {
        for bytes in [
            br#"{"version":"0.2","version":"0.2","runners":[]}"#.as_slice(),
            br#"{"version":"0.2","runners":[],"max_parallel_workers":1,"max_parallel_workers":1}"#,
            br#"{"version":"0.2","runners":[],"unknown":true}"#,
            br#"{"version":"0.2"}"#,
            br#"{"version":"0.2-draft","runners":[{"name":"a","program":"cargo","args":[],"args":[]}]}"#,
            br#"{"version":"0.2-draft","runners":[{"name":"a","program":"cargo","args":[],"tier":"standard"}]}"#,
            br#"{"version":"0.2","runners":[{"id":"a","cmd":"cargo","args":[],"tier":"standard","capabilities":["check"],"write_access":false}]}"#,
            b"{\"version\":\"\xff\",\"runners\":[]}",
        ] {
            assert!(RunnerConfig::parse(bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn routes_map_global_locked_orchestrator_and_fallback_in_order() {
        let mut config = RunnerConfig::parse(config_json().to_string().as_bytes()).unwrap();
        let tasks = [
            task(
                "T02",
                "runner: delegate\nrouting_reason: \"test run\"\n",
                r#"["src/b.rs"]"#,
            ),
            task("T01", "runner: unknown\n", r#"["src/a.rs"]"#),
            task("T03", "", r#"["src/c.rs"]"#),
        ];
        let plan_all = plan(&config, &tasks, Some("operator"), &["T01=delegate"]).unwrap();
        let actual: Vec<_> = plan_all
            .routes
            .iter()
            .map(|row| {
                (
                    row.task.id.as_str(),
                    row.runner.id.as_str(),
                    row.decision.label(),
                )
            })
            .collect();
        assert_eq!(
            actual,
            [
                ("T01", "delegate", "map"),
                ("T02", "operator", "worker"),
                ("T03", "operator", "worker")
            ]
        );
        let delegated = plan(&config, &tasks, None, &["T01=operator"]).unwrap();
        assert_eq!(delegated.routes[1].decision, Decision::Orchestrator);
        assert_eq!(delegated.routes[1].reason, "test run");
        assert_eq!(delegated.routes[2].decision, Decision::Fallback);
        assert!(delegated.routes[2].reason.contains("warning"));
        config.routing_mode = RoutingMode::UserLocked;
        let locked = plan(&config, &tasks, None, &[]).unwrap();
        assert!(locked
            .routes
            .iter()
            .all(|row| row.decision == Decision::UserLocked && row.runner.id == "operator"));
    }

    #[test]
    fn refuses_invalid_selected_preferences_and_mappings() {
        let config = RunnerConfig::parse(config_json().to_string().as_bytes()).unwrap();
        for preference in [
            "runner: missing\nrouting_reason: stand-alone tests\n",
            "runner: operator\nrouting_reason: stand-alone tests\n",
            "runner: scout\nrouting_reason: stand-alone tests\n",
            "runner: delegate\nrouting_reason: \"  \"\n",
            "runner: delegate\n",
        ] {
            let tasks = [task("T01", preference, r#"["a"]"#)];
            assert!(plan(&config, &tasks, None, &[]).is_err(), "{preference}");
            assert!(plan(&config, &tasks, Some("operator"), &[]).is_ok());
        }
        let tasks = [task("T01", "", r#"["a"]"#), task("T02", "", r#"["b"]"#)];
        for mappings in [
            &["T01=operator,T01=delegate"][..],
            &["T99=operator"],
            &["T01=missing"],
            &["T01"],
            &["T01=operator,"],
        ] {
            assert!(
                plan(&config, &tasks, None, mappings).is_err(),
                "{mappings:?}"
            );
        }
        assert!(plan(&config, &tasks, None, &["T01=operator,T02=operator"]).is_ok());
    }

    #[test]
    fn opts_in_only_from_supported_frontmatter() {
        let historical = include_str!("../.project/tasks/T07.md");
        assert!(parse_task("T07.md", historical).unwrap().is_none());
        assert!(parse_task("T08.md", "# Old task\n---\ndispatch: true\n---")
            .unwrap()
            .is_none());
        assert!(parse_task("task.md", "---\ndispatch: true\n---")
            .unwrap()
            .is_none());
        let markdown = "\u{feff}---\r\ndispatch: true\r\nscope_files: [\"src/a b.rs\"]\r\n---\r\n~~~\r\n# code\r\n~~~\r\n<!--\r\n# comment\r\n-->\r\n# Real title ###\r\n";
        assert_eq!(
            parse_task("T01.md", markdown).unwrap().unwrap().title,
            "Real title"
        );
        for header in [
            "dispatch: yes",
            "dispatch: true\nrunner: a\nrunner: b",
            "dispatch: true\nscope_files: [\"a\"]\nprogram: cargo",
            "dispatch: true\nscope_files: []",
            "dispatch: true\nscope_files:\n  - a",
            "dispatch: true\ndispatch: false\nscope_files: [\"a\"]",
        ] {
            assert!(parse_task("T01.md", &format!("---\n{header}\n---\n# Title")).is_err());
        }
        assert!(parse_task(
            "T01.md",
            "---\ndispatch: true\nscope_files: [\"a\"]\n---\n## No title"
        )
        .is_err());
    }

    #[test]
    fn selects_the_markdown_h1_after_a_block_tag() {
        let markdown = "---\ndispatch: true\nscope_files: [\"file.txt\"]\n---\n<div>\n# HTML block example\n</div>\n\n# Actual task title\n";
        let task = parse_task("T44.md", markdown).unwrap().unwrap();
        assert_eq!(task.title, "Actual task title");

        let body = "  <SECTION class=\"sample\">\n</SECTION>\n# Still in HTML\n \t\nSetext title\n============";
        assert_eq!(first_h1(body.lines()).as_deref(), Some("Setext title"));
        let body = "<diversion example\n# Heading outside known block tags";
        assert_eq!(
            first_h1(body.lines()).as_deref(),
            Some("Heading outside known block tags")
        );
    }

    #[test]
    fn rejects_a_task_whose_only_heading_shaped_line_is_in_html() {
        let markdown = "---\ndispatch: true\nscope_files: [\"file.txt\"]\n---\n<div>\n# HTML block example\n</div>";
        assert_eq!(
            parse_task("T44.md", markdown).unwrap_err(),
            RoutingError::Invalid("T44.md: expected an H1 after frontmatter".to_owned())
        );
    }

    // CHANGED: Cover HTML block termination and the paragraph interruption boundary.
    #[test]
    fn finds_headings_outside_commonmark_html_blocks() {
        for (block, separator) in [
            ("<script>\n\n# Hidden\n</SCRIPT>", "\n"),
            ("<pre>\n# Hidden\n</pre>", "\n"),
            ("<style>\n# Hidden\n</style>", "\n"),
            ("<textarea>\n# Hidden\n</textarea>", "\n"),
            ("<!DOCTYPE\n# Hidden\n>", "\n"),
            ("<?instruction\n# Hidden\n?>", "\n"),
            ("<![CDATA[\n# Hidden\n]]>", "\n"),
            (
                "<custom-tag data-label='>'>\n# Hidden\n</custom-tag>",
                "\n\t\n",
            ),
            ("</custom-tag>\n# Hidden", "\n\n"),
        ] {
            assert_eq!(first_h1(block.lines()), None, "{block}");
            let body = format!("{block}{separator}# Real heading");
            assert_eq!(
                first_h1(body.lines()).as_deref(),
                Some("Real heading"),
                "{body}"
            );
        }
        let body = "Title starts here\n<custom-tag>\n===";
        assert_eq!(
            first_h1(body.lines()).as_deref(),
            Some("Title starts here <custom-tag>")
        );
    }

    // CHANGED: Check that only a real paragraph can become a Setext title.
    #[test]
    fn distinguishes_headings_from_other_markdown_blocks() {
        for block in [
            "***\n===",
            "- - -\n===",
            "- List item\n===",
            "1. List item\n  ===",
            "- item\n  # Nested list heading",
            "> # Nested quote heading",
            "## Level two\n===",
            "Setext level two\n---\n===",
        ] {
            assert_eq!(first_h1(block.lines()), None, "{block}");
            let body = format!("{block}\n\n# Real heading");
            assert_eq!(
                first_h1(body.lines()).as_deref(),
                Some("Real heading"),
                "{body}"
            );
        }
        let body = "  **First** &amp; `code`\n    next line\n===\n# Later heading";
        assert_eq!(
            first_h1(body.lines()).as_deref(),
            Some("**First** &amp; `code` next line")
        );
    }

    // CHANGED: Backtick info may invalidate a fence, while tilde info can include a backtick.
    #[test]
    fn checks_fence_openers_and_closers_before_skipping_headings() {
        for body in [
            "``` text `\n# Real heading",
            "~~~ text `\n# Hidden\n~~~\n# Real heading",
            "````\n```\n    ````\n# Hidden\n````\n# Real heading",
        ] {
            assert_eq!(
                first_h1(body.lines()).as_deref(),
                Some("Real heading"),
                "{body}"
            );
        }
    }

    #[test]
    fn reports_all_exact_scope_conflicts_in_stable_order() {
        let config = RunnerConfig::parse(config_json().to_string().as_bytes()).unwrap();
        let tasks = [
            task("T03", "", r#"["src/B","src/A"]"#),
            task("T02", "", r#"["src/b","src/a"]"#),
            task("T01", "", r#"["SRC/a","other"]"#),
        ];
        let planned = plan(&config, &tasks, None, &[]).unwrap();
        assert_eq!(
            planned.conflicts,
            [
                ScopeConflict {
                    path: "src/a".into(),
                    task_ids: vec!["T01", "T02", "T03"]
                },
                ScopeConflict {
                    path: "src/b".into(),
                    task_ids: vec!["T02", "T03"]
                },
            ]
        );
        assert_eq!(display_field("a|\t\u{1b}"), r"a\|\t\u{1b}");
    }

    #[test]
    fn validates_exact_scopes_against_filesystem_and_policy() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let protected = compile_globset(&["restricted/**".into()]).unwrap();
        for name in [
            "../a", "./a", "/a", "C:/a", "a\\b", "src/*", "a//b", "COM1.txt", "a/file.",
        ] {
            assert!(
                validate_scope_syntax("T01", &[name.into()]).is_err(),
                "{name}"
            );
        }
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("AGENTS.md"), crate::adapters::BEGIN_MARKER).unwrap();
        for name in [
            ".git/config",
            ".BITELOCK/runners.json",
            ".project/TASKS/T01.md",
            "Restricted/NEW",
            "src",
            "AGENTS.md",
        ] {
            assert!(
                matches!(
                    validate_scope_path(root, name, &protected),
                    Err(RoutingError::Unsafe(_))
                ),
                "{name}"
            );
        }
        assert!(validate_scope_path(root, "src/new/nested.rs", &protected).is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("src"), root.join("link")).unwrap();
            assert!(matches!(
                validate_scope_path(root, "link/new.rs", &protected),
                Err(RoutingError::Unsafe(_))
            ));
        }
    }

    #[test]
    fn snapshots_root_config_and_opted_in_tasks_with_read_only_loaders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join(".git"), "gitdir: local-linked-marker").unwrap();
        fs::create_dir(root.join(".bitelock")).unwrap();
        fs::write(
            root.join(".bitelock/runners.json"),
            config_json().to_string(),
        )
        .unwrap();
        fs::create_dir_all(root.join(".project/tasks")).unwrap();
        fs::write(
            root.join(".project/tasks/T02.md"),
            "---\ndispatch: true\nscope_files: [\"src/a.rs\"]\n---\n# Local task",
        )
        .unwrap();
        fs::write(root.join(".project/tasks/T01.md"), "# Historical task").unwrap();
        assert_eq!(repo_root(&root.join(".project/tasks")).unwrap(), root);
        let config = RunnerConfig::load(&root).unwrap();
        let tasks = load_tasks(&root, &[]).unwrap();
        let planned = plan(&config, &tasks, None, &[]).unwrap();
        assert_eq!(planned.routes.len(), 1);
        assert_eq!(planned.routes[0].task.id, "T02");
        assert!(planned.conflicts.is_empty());
    }
}

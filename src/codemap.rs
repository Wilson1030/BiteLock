use crate::cli::CodemapArgs;
use crate::{git, EXIT_ERROR, EXIT_PASS};
use regex::Regex;
use std::borrow::Cow; // CHANGED
use std::fs;
use std::io;
use std::path::Path;
use walkdir::{DirEntry, WalkDir};

const OUTPUT: &str = ".project/CODEMAP.md";
const EXCLUDED_DIRS: &[&str] = &["target", "node_modules", ".venv", "dist"];

pub fn run_codemap(args: &CodemapArgs) -> u8 {
    let result = git::repo_root(Path::new("."))
        .map_err(|error| error.to_string()) // CHANGED
        .and_then(|root| {
            write_map(&root, args.max_kb.saturating_mul(1024)).map_err(|error| error.to_string())
            // CHANGED
        });
    match result {
        Ok(()) => {
            println!("Wrote {OUTPUT}");
            EXIT_PASS
        }
        Err(error) => {
            eprintln!("codemap: {error}");
            EXIT_ERROR
        }
    }
}

fn write_map(root: &Path, max_bytes: usize) -> io::Result<()> {
    let root = root.canonicalize()?;
    let project = root.join(".project");
    match fs::symlink_metadata(&project) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&project)?,
        result => {
            if !result?.is_dir() || project.canonicalize()? != project {
                return Err(io::Error::other(".project must be a local directory"));
            }
        }
    }
    let destination = root.join(OUTPUT);
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        result => {
            if !result?.is_file() || destination.canonicalize()? != destination {
                return Err(io::Error::other("CODEMAP.md must be a local regular file"));
            }
        }
    }
    fs::write(destination, render_map(&root, max_bytes)?)
}

fn include_entry(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    !entry.path_is_symlink()
        && !name.eq_ignore_ascii_case(".git")
        && !(entry.file_type().is_dir()
            && EXCLUDED_DIRS
                .iter()
                .any(|dir| name.eq_ignore_ascii_case(dir)))
}

fn render_map(root: &Path, max_bytes: usize) -> io::Result<String> {
    let mut entries = Vec::new();
    for entry in WalkDir::new(root)
        .min_depth(1)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(include_entry)
    {
        let entry = entry?;
        let path = entry
            .path()
            .strip_prefix(root)
            .expect("entry is below root");
        let relative = path
            .iter()
            .map(|part| part.to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if !relative.eq_ignore_ascii_case(OUTPUT)
            && (entry.file_type().is_dir() || entry.file_type().is_file())
        {
            entries.push((relative, entry));
        }
    }
    entries.sort_by(|(left, a), (right, b)| left.cmp(right).then(a.path().cmp(b.path())));

    let mut map = String::new();
    if !append(&mut map, "# Codemap\n\n", max_bytes) {
        return Ok(map);
    }
    let parsers = Parsers::new();
    for (relative, entry) in entries {
        let name: String = relative.chars().flat_map(char::escape_debug).collect();
        let suffix = if entry.file_type().is_dir() { "/" } else { "" };
        if !append(&mut map, &format!("    {name}{suffix}\n"), max_bytes) {
            break;
        }
        if let Some(parser) = parsers.for_file(entry.path()) {
            let bytes = fs::read(entry.path())?;
            if let Ok(source) = std::str::from_utf8(&bytes) {
                // CHANGED: Mask literals before matching declarations.
                let source = parser.source(source);
                for symbol in symbols(parser.declarations, &source) {
                    if !append(&mut map, &format!("        {symbol}\n"), max_bytes) {
                        return Ok(map);
                    }
                }
            }
        }
    }
    Ok(map)
}

fn append(map: &mut String, line: &str, max_bytes: usize) -> bool {
    if line.len() <= max_bytes - map.len() {
        map.push_str(line);
        return true;
    }
    let marker = "    ... (truncated)\n";
    if marker.len() <= max_bytes - map.len() {
        map.push_str(marker);
    }
    false
}

struct Parsers {
    rust: Regex,
    python: Regex,
    javascript: Regex,
    js_lexer: JavaScriptLexer, // CHANGED
    go: Regex,
}

// CHANGED: JS literals and JSX markup are opaque to declaration matching.
struct SourceParser<'a> {
    declarations: &'a Regex,
    javascript: Option<(&'a JavaScriptLexer, bool)>,
}

impl SourceParser<'_> {
    fn source<'a>(&self, source: &'a str) -> Cow<'a, str> {
        match self.javascript {
            Some((lexer, jsx)) => lexer.mask(source, jsx),
            None => Cow::Borrowed(source),
        }
    }
}

struct JavaScriptLexer {
    code: Regex,
    regex_literal: Regex,
    jsx_start: Regex,
    jsx_tag: Regex,
    jsx_text: Regex,
}

enum JsxContext {
    Tag,
    Text,
    Expression(usize),
}

impl JavaScriptLexer {
    fn new(name: &str, comments: &str) -> Self {
        let strings = r#""(?:\\(?:\r\n|(?s:.))|[^"\\\r\n])*"|'(?:\\(?:\r\n|(?s:.))|[^'\\\r\n])*'"#;
        let backticks = r"\x60(?:\\(?s:.)|[^\x60\\])*\x60";
        let regex_atom = r"\\[^\r\n]|\[(?:\\[^\r\n]|[^\\\]\r\n])*\]|[^*/\\\[\r\n]";
        Self {
            code: Regex::new(&format!(
                r"{comments}|{strings}|{backticks}|\.{name}|{name}|=>|<<=?|<=|\+\+|--|[^\s]"
            ))
            .unwrap(),
            regex_literal: Regex::new(&format!(
                r"\A/(?:{regex_atom})(?:{regex_atom}|\*)*/[a-zA-Z]*"
            ))
            .unwrap(),
            // A type parameter comma or default distinguishes a TSX generic arrow.
            // A simple extends clause followed by parameters is also common.
            jsx_start: Regex::new(&format!(
                r"\A(?:<{name}\s*[,=]|<{name}\s+extends\s+(?:[^<>\r\n]|<[^<>\r\n]*>)+>\s*\([^)\r\n]*\)\s*(?::[^=\r\n]+)?=>|(?P<tag><(?:>|{name}[\s/>.:-])))"
            ))
            .unwrap(),
            jsx_tag: Regex::new(r#""[^"]*"|'[^']*'|/>|[>{]"#).unwrap(),
            jsx_text: Regex::new(r"</[^<>]*>|[<{]").unwrap(),
        }
    }

    fn code_token<'a>(
        &self,
        source: &'a str,
        at: usize,
        expression_start: bool,
    ) -> Option<(usize, &'a str)> {
        let token = self.code.find_at(source, at)?;
        let text = token.as_str();
        if text == "/" && expression_start {
            if let Some(literal) = self.regex_literal.find(&source[token.start()..]) {
                return Some((token.start(), literal.as_str()));
            }
        }
        Some((token.start(), text))
    }

    fn starts_jsx(&self, source: &str) -> bool {
        self.jsx_start
            .captures(source)
            .is_some_and(|token| token.name("tag").is_some())
    }

    fn jsx_end(&self, source: &str, mut at: usize) -> usize {
        let mut contexts = vec![JsxContext::Tag];
        let mut expression_start = true;
        while let Some(context) = contexts.last_mut() {
            match context {
                JsxContext::Tag | JsxContext::Text => {
                    let lexer = match context {
                        JsxContext::Tag => &self.jsx_tag,
                        _ => &self.jsx_text,
                    };
                    let Some(token) = lexer.find_at(source, at) else {
                        return source.len();
                    };
                    at = token.end();
                    match token.as_str() {
                        ">" => *context = JsxContext::Text,
                        "<" => contexts.push(JsxContext::Tag),
                        "{" => {
                            contexts.push(JsxContext::Expression(0));
                            expression_start = true;
                        }
                        close if close == "/>" || close.starts_with("</") => {
                            contexts.pop();
                            expression_start = false;
                        }
                        _ => {}
                    }
                }
                JsxContext::Expression(depth) => {
                    let Some((start, token)) = self.code_token(source, at, expression_start) else {
                        return source.len();
                    };
                    at = start + token.len();
                    match token {
                        "{" => *depth += 1,
                        "}" if *depth == 0 => {
                            contexts.pop();
                        }
                        "}" => *depth -= 1,
                        "<" if expression_start && self.starts_jsx(&source[start..]) => {
                            contexts.push(JsxContext::Tag);
                        }
                        _ => {}
                    }
                    expression_start = js_expression_start(token, expression_start);
                }
            }
        }
        at
    }

    fn mask<'a>(&self, source: &'a str, jsx: bool) -> Cow<'a, str> {
        let mut at = 0;
        let mut expression_start = true;
        let mut masked = None;
        while let Some((start, token)) = self.code_token(source, at, expression_start) {
            at = start + token.len();
            let is_jsx =
                jsx && token == "<" && expression_start && self.starts_jsx(&source[start..]);
            if is_jsx {
                at = self.jsx_end(source, at);
            }
            if is_jsx
                || token.starts_with(['"', '\'', '\x60'])
                || (token.starts_with('/') && token.len() > 1)
            {
                let bytes = masked.get_or_insert_with(|| source.as_bytes().to_vec());
                // Keep line breaks and prevent matching across the masked token.
                for byte in &mut bytes[start..at] {
                    if !matches!(byte, b'\n' | b'\r') {
                        *byte = b'.';
                    }
                }
            }
            expression_start = !is_jsx && js_expression_start(token, expression_start);
        }
        match masked {
            Some(bytes) => Cow::Owned(String::from_utf8(bytes).expect("mask preserves UTF-8")),
            None => Cow::Borrowed(source),
        }
    }
}

fn js_expression_start(token: &str, previous: bool) -> bool {
    match token {
        "return" | "throw" | "yield" | "case" | "typeof" | "void" | "delete" | "await" | "("
        | "[" | "{" | "=" | "=>" | "," | ":" | "?" | ";" | "!" | "~" | "+" | "-" | "*" | "%"
        | "&" | "|" | "^" | "<" | "<<" | "<<=" | "<=" | "/" => true,
        "++" | "--" => previous,
        _ if token.starts_with("//") || token.starts_with("/*") => previous,
        _ => false,
    }
}

impl Parsers {
    fn new() -> Self {
        let c_comments = r"//[^\r\n]*|/\*(?s:.*?)\*/";
        let strings = r#""(?:\\.|[^"\\\r\n])*"|'(?:\\.|[^'\\\r\n])*'"#;
        let rust_strings = r##"(?:br|r)#+"(?s:.*?)"#+|"(?:\\(?s:.)|[^"\\])*"|'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^'\\\r\n])'"##;
        let python_strings = r#"#[^\r\n]*|"""(?s:.*?)"""|'''(?s:.*?)'''"#;
        let js_prefix = r"(?:(?:export|default|declare|abstract|async)[ \t]+)*";
        let name = r"[\p{XID_Start}_$][\p{XID_Continue}$]*";

        Self {
            rust: Regex::new(&format!(
                r#"(?m)^[ \t]*(?:pub(?:\([^)\r\n]+\))?[ \t]+)?(?:(?:async|unsafe|const|extern(?:[ \t]+"[^"\r\n]*")?)[ \t]+)*(?P<kind>mod|struct|enum|trait|fn)[ \t]+(?P<name>(?:r#)?{name})|{c_comments}|{rust_strings}|[{{}}()\[\]]"#
            )).unwrap(),
            python: Regex::new(&format!(
                r"(?m)^(?:async[ \t]+)?(?P<kind>def|class)[ \t]+(?P<name>{name})|{python_strings}|{strings}|[{{}}()\[\]]"
            )).unwrap(),
            javascript: Regex::new(&format!(
                r"(?m)(?:^[ \t]*|\bexport[ \t]+){js_prefix}(?P<kind>class|function|interface|type|enum|namespace|module)[ \t*]+(?P<name>{name})|^[ \t]*{js_prefix}(?:const|let|var)[ \t]+(?P<binding>{name})[ \t]*(?::[^=\r\n]+)?=[ \t]*(?:async[ \t]+)?(?:function\b|(?:{name}|\([^)\r\n]*\))[ \t]*(?::[^=\r\n]+)?=>)|[{{}}()\[\]]" // CHANGED
            )).unwrap(),
            js_lexer: JavaScriptLexer::new(name, c_comments), // CHANGED
            go: Regex::new(&format!(
                r"(?m)^[ \t]*(?P<kind>package|func|type)[ \t]+(?P<name>{name})|^[ \t]*(?P<group>type[ \t]*\()|^[ \t]*(?P<group_name>{name})|{c_comments}|{strings}|\x60[^\x60]*\x60|[{{}}()\[\]]" // CHANGED
            )).unwrap(),
        }
    }

    // CHANGED: Enable JSX markup recognition for JSX and TSX files.
    fn for_file(&self, path: &Path) -> Option<SourceParser<'_>> {
        let extension = path.extension()?.to_str()?;
        let (declarations, javascript) = match extension {
            "rs" => (&self.rust, None),
            "py" | "pyi" => (&self.python, None),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => (
                &self.javascript,
                Some((&self.js_lexer, matches!(extension, "jsx" | "tsx"))),
            ),
            "go" => (&self.go, None),
            _ => return None,
        };
        Some(SourceParser {
            declarations,
            javascript,
        })
    }
}

fn symbols<'a>(parser: &'a Regex, source: &'a str) -> impl Iterator<Item = String> + 'a {
    let mut depth = 0_usize;
    let mut go_type_group = false;
    parser.captures_iter(source).filter_map(move |token| {
        match &token[0] {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => {
                depth = depth.saturating_sub(1);
                go_type_group &= depth > 0;
            }
            _ if token.name("group").is_some() => {
                go_type_group = depth == 0;
                depth += 1;
            }
            _ if go_type_group && depth == 1 => {
                if let Some(name) = token.name("group_name") {
                    return Some(format!("type {}", name.as_str()));
                }
            }
            _ if depth == 0 => {
                if let Some(name) = token.name("name") {
                    return Some(format!("{} {}", &token["kind"], name.as_str()));
                }
                if let Some(name) = token.name("binding") {
                    return Some(format!("function {}", name.as_str()));
                }
            }
            _ => {}
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_sorted_paths_and_prunes_excluded_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for excluded in [".git", "target", "node_modules", ".venv", "dist"] {
            let path = root.join("a").join(excluded);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("hidden.rs"), "fn hidden() {}").unwrap();
        }
        fs::write(root.join("z.txt"), "").unwrap();
        fs::write(root.join("a/show.rs"), "pub fn show() {}").unwrap();
        write_map(root, 1024).unwrap();
        let first = fs::read_to_string(root.join(OUTPUT)).unwrap();
        assert_eq!(
            first,
            "# Codemap\n\n    .project/\n    a/\n    a/show.rs\n        fn show\n    z.txt\n"
        );
        write_map(root, 1024).unwrap();
        assert_eq!(fs::read_to_string(root.join(OUTPUT)).unwrap(), first);
    }

    #[test]
    fn extracts_top_level_symbols_in_each_language() {
        let parsers = Parsers::new();
        let cases: &[(&str, &str, &[&str])] = &[
            ("lib.rs", "pub(crate) mod util {\n fn nested() {}\n}\npub struct Item;\n/*\nfn phantom() {}\n*/\npub async fn run() {}\n", &["mod util", "struct Item", "fn run"]),
            ("app.py", "\"\"\"\ndef phantom(): pass\n\"\"\"\nclass Thing:\n    def method(self): pass\nasync def café(): pass\n", &["class Thing", "def café"]),
            ("app.tsx", "export interface Shape {}\nexport default class View {\n  method() {}\n}\nexport async function fetch() {}\nexport const build = (value: string): string => value;\n", &["interface Shape", "class View", "function fetch", "function build"]),
            ("app.mjs", "const sample = \x60\nfunction phantom() {}\n\x60;\nexport function* generate() {}\n", &["function generate"]),
            ("app.go", "package fixture\ntype (\n  Grouped struct {\n    Embedded struct {}\n  }\n)\ntype Item struct {}\nfunc (i Item) Method() {}\nfunc Start() {}\n", &["package fixture", "type Grouped", "type Item", "func Start"]),
        ];
        for &(file, source, expected) in cases {
            let parser = parsers.for_file(Path::new(file)).unwrap();
            let source = parser.source(source); // CHANGED
            assert_eq!(
                symbols(parser.declarations, &source).collect::<Vec<_>>(), // CHANGED
                expected,
                "{file}"
            );
        }
    }

    #[test]
    fn renders_grouped_go_types_and_same_line_and_post_regex_js_exports() {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "grouped.go",
                "package widget\ntype (\n  Count int\n  Alias = int\n  Box struct{}\n)\n",
            ),
            (
                "regex.mjs",
                "const brace = /[{]/;\nexport function afterRegex() {}\n",
            ),
            (
                "same_line.mjs",
                "export function first() {} export function second() {}\n",
            ),
        ] {
            fs::write(dir.path().join(file), source).unwrap();
        }
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n",
                "    grouped.go\n        package widget\n        type Count\n",
                "        type Alias\n        type Box\n",
                "    regex.mjs\n        function afterRegex\n",
                "    same_line.mjs\n        function first\n        function second\n",
            )
        );
    }

    // CHANGED: Assert complete output for both reported failures.
    #[test]
    fn renders_exports_after_arrow_regex_and_jsx_text() {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in [
            (
                "arrow.mjs",
                "export const matches = () => /[{]/;\nexport function later() {}\n",
            ),
            (
                "text.tsx",
                "const label = <div>export function phantom</div>;\nexport function real() {}\n",
            ),
        ] {
            fs::write(dir.path().join(name), source).unwrap();
        }
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n",
                "    arrow.mjs\n        function matches\n        function later\n",
                "    text.tsx\n        function real\n",
            ),
        );
    }

    // CHANGED: Exercise neighboring code, literals, and nested JSX.
    #[test]
    fn renders_exports_across_javascript_and_jsx_lexical_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in [
            (
                "contexts.mjs",
                concat!(
                    "const formatted = \x60export function templateText\x60;\n",
                    r#"export const matches = () => /* comment */ /[\/{}]|export function phantom/g;
const ratio = total / list[0] / (scale + 1);
const predicate = [/[[{]/, 'export function stringText'];
export function returned() { return /[}]/; } export function next() {}
"#,
                ),
            ),
            (
                "types.ts",
                "const asserted = <Item>value; export function afterAssertion() {}\n",
            ),
            (
                "view.tsx",
                r#"const generic = <T extends Box<Item>,>(value: T) => value;
const comparison = left < right;
const shifted = left <<right;
const view = <><box-card title="> export function attributeText">
  export function bodyText
  <Leaf data={{ value: /[}]/ }} />
  {ready ? <span>export function nestedText</span> : "export function expressionText"}
</box-card></>; export function afterMarkup() {}
const inline = <Leaf />; export function afterSelfClosing() {}
"#,
            ),
        ] {
            fs::write(dir.path().join(name), source).unwrap();
        }
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n",
                "    contexts.mjs\n        function matches\n",
                "        function returned\n        function next\n",
                "    types.ts\n        function afterAssertion\n",
                "    view.tsx\n        function afterMarkup\n        function afterSelfClosing\n",
            ),
        );
    }

    #[test]
    fn caps_output_on_complete_utf8_lines() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("é.py"), "def café(): pass\n").unwrap();
        let header_and_path = "# Codemap\n\n    é.py\n";
        let max = header_and_path.len() + "        def café\n".len() - 1;
        let map = render_map(dir.path(), max).unwrap();
        assert_eq!(map, header_and_path);
        assert!(map.len() <= max);
        assert!(render_map(dir.path(), 0).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn omits_source_links_and_rejects_destination_links() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external = outside.path().join("external.rs");
        fs::write(&external, "fn external() {}").unwrap();
        symlink(&external, root.path().join("file.rs")).unwrap();
        symlink(outside.path(), root.path().join("elsewhere")).unwrap();
        symlink(outside.path(), root.path().join(".project")).unwrap();
        assert_eq!(render_map(root.path(), 1024).unwrap(), "# Codemap\n\n");
        assert!(write_map(root.path(), 1024).is_err());
        fs::remove_file(root.path().join(".project")).unwrap();
        fs::create_dir(root.path().join(".project")).unwrap();
        symlink(&external, root.path().join(OUTPUT)).unwrap();
        assert!(write_map(root.path(), 1024).is_err());
        assert_eq!(fs::read_to_string(external).unwrap(), "fn external() {}");
    }
}

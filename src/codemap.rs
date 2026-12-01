use crate::cli::CodemapArgs;
use crate::{git, EXIT_ERROR, EXIT_PASS};
use std::borrow::Cow;
use std::fs;
use std::io;
use std::path::Path;
use walkdir::{DirEntry, WalkDir};

mod syntax; // CHANGED: Extract declarations from top-level syntax nodes.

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
    for (relative, entry) in entries {
        let name = escape_controls(&relative); // CHANGED
        let suffix = if entry.file_type().is_dir() { "/" } else { "" };
        if !append(&mut map, &format!("    {name}{suffix}\n"), max_bytes) {
            break;
        }
        if let Some(language) = syntax::Language::from_path(entry.path()) {
            let bytes = fs::read(entry.path())?;
            if let Ok(source) = std::str::from_utf8(&bytes) {
                for symbol in language.symbols(source) {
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

// CHANGED: Keep printable source and path characters and escape embedded line controls.
fn escape_controls(value: &str) -> Cow<'_, str> {
    if !value.chars().any(char::is_control) {
        return Cow::Borrowed(value);
    }
    let mut escaped = String::new();
    for character in value.chars() {
        if character.is_control() {
            escaped.extend(character.escape_debug());
        } else {
            escaped.push(character);
        }
    }
    Cow::Owned(escaped)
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
        let cases: &[(&str, &str, &[&str])] = &[
            ("lib.rs", "pub(crate) mod util {\n fn nested() {}\n}\npub struct Item;\n/*\nfn phantom() {}\n*/\npub async fn run() {}\n", &["mod util", "struct Item", "fn run"]),
            ("app.py", "\"\"\"\ndef phantom(): pass\n\"\"\"\nclass Thing:\n    def method(self): pass\nasync def café(): pass\n", &["class Thing", "def café"]),
            ("app.tsx", "export interface Shape {}\nexport default class View {\n  method() {}\n}\nexport async function fetch() {}\nexport const build = (value: string): string => value;\n", &["interface Shape", "class View", "function fetch", "function build"]),
            ("app.mjs", "const sample = \x60\nfunction phantom() {}\n\x60;\nexport function* generate() {}\n", &["function generate"]),
            ("app.go", "package fixture\ntype (\n  Grouped struct {\n    Embedded struct {}\n  }\n)\ntype Item struct {}\nfunc (i Item) Method() {}\nfunc Start() {}\n", &["package fixture", "type Grouped", "type Item", "func Start"]),
        ];
        for &(file, source, expected) in cases {
            let language = syntax::Language::from_path(Path::new(file)).unwrap();
            assert_eq!(
                language.symbols(source), // CHANGED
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
                "    view.tsx\n        function generic\n        function afterMarkup\n        function afterSelfClosing\n",
            ),
        );
    }

    // CHANGED: Exercise all six independently reproduced failures through map rendering.
    #[test]
    fn renders_only_real_declarations_and_preserves_printable_paths() {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "bindings.mjs",
                "export function seed() {} export const make = x => x;\n\
                 export const collect = async()=>3;\nexport function ready() {}\n",
            ),
            ("it's.md", ""),
            (
                "nested.rs",
                "/* outer\n    /* inner */\nfn phantom() {}\n*/\nfn actual() {}\n",
            ),
            (
                "template.mjs",
                "const message = \x60outer \x24{\x60export function phantom\x60}\x60;\n\
                 export function visible() {}\n",
            ),
            (
                "view.tsx",
                "export default <section>export function imaginary</section>;\n\
                 export function visible() {}\n",
            ),
        ] {
            fs::write(dir.path().join(file), source).unwrap();
        }
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n",
                "    bindings.mjs\n        function seed\n        function make\n",
                "        function collect\n        function ready\n",
                "    it's.md\n",
                "    nested.rs\n        fn actual\n",
                "    template.mjs\n        function visible\n",
                "    view.tsx\n        function visible\n",
            ),
        );
    }

    // CHANGED: A syntax error suppresses declarations for that file, including earlier ones.
    #[test]
    fn keeps_paths_for_incomplete_and_invalid_source() {
        let dir = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "incomplete.go",
                "package sample\nfunc First() {}\nfunc Broken(",
            ),
            (
                "incomplete.mjs",
                "export function first() {}\nconst broken = ;",
            ),
            ("incomplete.py", "def first(): pass\nclass Broken("),
            ("incomplete.rs", "fn first() {}\nfn broken("),
            (
                "invalid.ts",
                "export function first() {}\nexport interface Broken implements Missing {}",
            ),
        ] {
            fs::write(dir.path().join(file), source).unwrap();
        }
        fs::write(dir.path().join("invalid_utf8.rs"), [0xff]).unwrap();
        fs::write(dir.path().join("working.py"), "def still_listed(): pass\n").unwrap();
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n",
                "    incomplete.go\n    incomplete.mjs\n    incomplete.py\n    incomplete.rs\n",
                "    invalid.ts\n    invalid_utf8.rs\n    working.py\n        def still_listed\n",
            ),
        );
    }

    // CHANGED: Exercise ordinary nesting with native parser defaults and no stacker.
    #[test]
    fn extracts_root_items_from_deep_valid_source() {
        let dir = tempfile::tempdir().unwrap();
        let grouped = format!("{}1{}", "(".repeat(64), ")".repeat(64));
        let go_grouped = format!("{}1{}", "(".repeat(32), ")".repeat(32));
        let jsx = format!("{}label{}", "<div>".repeat(64), "</div>".repeat(64));
        for (file, source) in [
            (
                "deep.go",
                format!("package sample\nfunc Value() int {{ return {go_grouped} }}\n"),
            ),
            ("deep.py", format!("def value():\n    return {grouped}\n")),
            ("deep.rs", format!("fn value() -> i32 {{ {grouped} }}\n")),
            (
                "deep.tsx",
                format!("export function Value() {{ return {jsx}; }}\n"),
            ),
        ] {
            fs::write(dir.path().join(file), source).unwrap();
        }
        assert_eq!(
            render_map(dir.path(), 1024).unwrap(),
            concat!(
                "# Codemap\n\n    deep.go\n        package sample\n        func Value\n",
                "    deep.py\n        def value\n    deep.rs\n        fn value\n",
                "    deep.tsx\n        function Value\n",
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

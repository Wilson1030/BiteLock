use std::path::Path;

use oxc_ast::ast::{
    BindingPattern, Declaration, ExportDefaultDeclarationKind, Expression, Statement,
    VariableDeclaration,
};
use oxc_span::{GetSpan, SourceType};

pub(super) enum Language {
    Rust,
    Python,
    JavaScript(SourceType),
    Go,
}

impl Language {
    pub(super) fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                SourceType::from_path(path).ok().map(Self::JavaScript)
            }
            _ => None,
        }
    }

    pub(super) fn symbols(self, source: &str) -> Vec<String> {
        match self {
            Self::Rust => rust_symbols(source),
            Self::Python => python_symbols(source),
            Self::JavaScript(source_type) => js_symbols(source_type, source),
            Self::Go => go_symbols(source),
        }
    }
}

fn rust_symbols(source: &str) -> Vec<String> {
    use syn::Item;

    let Ok(file) = syn::parse_file(source) else {
        return Vec::new();
    };
    file.items
        .into_iter()
        .filter_map(|item| {
            let (kind, name) = match item {
                Item::Mod(item) => ("mod", item.ident),
                Item::Struct(item) => ("struct", item.ident),
                Item::Enum(item) => ("enum", item.ident),
                Item::Trait(item) => ("trait", item.ident),
                Item::TraitAlias(item) => ("trait", item.ident),
                Item::Fn(item) => ("fn", item.sig.ident),
                _ => return None,
            };
            Some(format!("{kind} {name}"))
        })
        .collect()
}

fn python_symbols(source: &str) -> Vec<String> {
    use ruff_python_ast::Stmt;

    let Ok(file) = ruff_python_parser::parse_module(source) else {
        return Vec::new();
    };
    file.into_syntax()
        .body
        .into_iter()
        .filter_map(|statement| {
            let (kind, name) = match statement {
                Stmt::ClassDef(node) => ("class", node.name),
                Stmt::FunctionDef(node) => ("def", node.name),
                _ => return None,
            };
            Some(format!("{kind} {name}"))
        })
        .collect()
}

fn go_symbols(source: &str) -> Vec<String> {
    use gosyn::ast::Declaration;

    let Ok(file) = gosyn::parse_source(source) else {
        return Vec::new();
    };
    let mut symbols = vec![format!("package {}", file.pkg_name.name)];
    for declaration in file.decl {
        match declaration {
            Declaration::Type(group) => symbols.extend(
                group
                    .specs
                    .into_iter()
                    .map(|spec| format!("type {}", spec.name.name)),
            ),
            Declaration::Function(function) if function.recv.is_none() => {
                symbols.push(format!("func {}", function.name.name));
            }
            _ => {}
        }
    }
    symbols
}

fn js_symbols(source_type: SourceType, source: &str) -> Vec<String> {
    use ExportDefaultDeclarationKind as Default;

    let allocator = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, source, source_type).parse();
    if parsed.fatal_error || parsed.diagnostics.has_errors() {
        return Vec::new();
    }

    let mut symbols = Vec::new();
    for statement in &parsed.program.body {
        let declaration = match statement {
            Statement::ExportDeclaration(export) => Some(&export.declaration),
            Statement::ExportDefaultDeclaration(export) => {
                let symbol = match &export.declaration {
                    Default::FunctionDeclaration(node) => {
                        node.id.as_ref().map(|id| format!("function {}", id.name))
                    }
                    Default::ClassDeclaration(node) => {
                        node.id.as_ref().map(|id| format!("class {}", id.name))
                    }
                    Default::TSInterfaceDeclaration(node) => {
                        Some(format!("interface {}", node.id.name))
                    }
                    _ => None,
                };
                symbols.extend(symbol);
                None
            }
            statement => statement.as_declaration(),
        };
        if let Some(declaration) = declaration {
            js_declaration(declaration, source, &mut symbols);
        }
    }
    symbols
}

fn js_declaration(declaration: &Declaration<'_>, source: &str, symbols: &mut Vec<String>) {
    use oxc_ast::ast::TSNamespaceDeclarationKind;

    let symbol = match declaration {
        Declaration::FunctionDeclaration(node) => {
            node.id.as_ref().map(|id| format!("function {}", id.name))
        }
        Declaration::ClassDeclaration(node) => {
            node.id.as_ref().map(|id| format!("class {}", id.name))
        }
        Declaration::TSTypeAliasDeclaration(node) => Some(format!("type {}", node.id.name)),
        Declaration::TSInterfaceDeclaration(node) => Some(format!("interface {}", node.id.name)),
        Declaration::TSEnumDeclaration(node) => Some(format!("enum {}", node.id.name)),
        Declaration::TSNamespaceDeclaration(node) => {
            let kind = match node.kind {
                TSNamespaceDeclarationKind::Module => "module",
                TSNamespaceDeclarationKind::Namespace => "namespace",
            };
            Some(format!("{kind} {}", node.id.name))
        }
        Declaration::TSExternalModuleDeclaration(node) => {
            let name = super::escape_controls(node.id.span.source_text(source));
            Some(format!("module {name}"))
        }
        Declaration::VariableDeclaration(node) => {
            symbols.extend(js_function_bindings(node, source));
            None
        }
        _ => None,
    };
    symbols.extend(symbol);
}

fn js_function_bindings<'a>(
    node: &'a VariableDeclaration<'_>,
    source: &'a str,
) -> impl Iterator<Item = String> + 'a {
    node.declarations.iter().filter_map(move |binding| {
        let BindingPattern::BindingIdentifier(id) = &binding.id else {
            return None;
        };
        let body_start = match binding.init.as_ref()? {
            Expression::ArrowFunctionExpression(function) => function.body.span().start,
            Expression::FunctionExpression(function) => function.body.as_ref()?.span.start,
            _ => return None,
        };
        let header = &source[id.span.start as usize..body_start as usize];
        (!header.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
            .then(|| format!("function {}", id.name))
    })
}

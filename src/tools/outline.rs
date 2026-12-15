//! Lightweight AST-based code outline extraction powered by `tree-sitter`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use rmcp::schemars;
use serde::Deserialize;
use tree_sitter::{Language, Node, Parser};

use crate::sandbox::WorkspaceSandbox;

const MAX_OUTLINE_FILE_BYTES: u64 = 1024 * 1024;
const MAX_OUTLINE_ENTRIES: usize = 500;
const OUTLINE_CACHE_CAPACITY: usize = 128;

thread_local! {
    static TS_PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct OutlineCacheKey {
    path: PathBuf,
    max_depth: usize,
}

#[derive(Debug, Clone)]
struct OutlineCacheEntry {
    modified: Option<SystemTime>,
    file_len: u64,
    total_lines: usize,
    lang: OutlineLang,
    body: String,
}

#[derive(Default)]
struct OutlineCache {
    order: VecDeque<OutlineCacheKey>,
    entries: HashMap<OutlineCacheKey, OutlineCacheEntry>,
}

impl OutlineCache {
    fn get(
        &self,
        key: &OutlineCacheKey,
        modified: Option<SystemTime>,
        file_len: u64,
    ) -> Option<&OutlineCacheEntry> {
        let entry = self.entries.get(key)?;
        // Only serve cache hits when mtime is available and both mtime and size match.
        if modified.is_some() && entry.modified == modified && entry.file_len == file_len {
            Some(entry)
        } else {
            None
        }
    }

    fn insert(&mut self, key: OutlineCacheKey, entry: OutlineCacheEntry) {
        if !self.entries.contains_key(&key) {
            if self.order.len() >= OUTLINE_CACHE_CAPACITY
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, entry);
    }
}

fn outline_cache() -> &'static Mutex<OutlineCache> {
    static CACHE: OnceLock<Mutex<OutlineCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(OutlineCache::default()))
}

/// Parameters for `file_outline`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FileOutlineParams {
    /// File path inside the workspace (absolute or relative to primary workspace root).
    pub path: String,
    /// Maximum symbol nesting depth (default 3, range 1..=6).
    pub max_depth: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutlineLang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Markdown,
    Toml,
}

impl OutlineLang {
    fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "md" | "markdown" => Some(Self::Markdown),
            "toml" => Some(Self::Toml),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Markdown => "markdown",
            Self::Toml => "toml",
        }
    }

    fn ts_language(self) -> Option<Language> {
        match self {
            Self::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
            Self::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
            Self::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
            Self::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
            Self::Python => Some(tree_sitter_python::LANGUAGE.into()),
            Self::Go => Some(tree_sitter_go::LANGUAGE.into()),
            Self::Markdown | Self::Toml => None,
        }
    }
}

struct SymbolDesc {
    kind: &'static str,
    name: String,
    recurse: bool,
}

struct OutlineEntry {
    depth: usize,
    start_line: usize,
    end_line: usize,
    kind: &'static str,
    name: String,
}

/// Extract a hierarchical symbol outline for a source file inside the workspace.
pub async fn file_outline_impl(
    sandbox: &WorkspaceSandbox,
    params: &FileOutlineParams,
) -> Result<String, String> {
    let resolved = sandbox
        .resolve_existing(&params.path)
        .map_err(|e| e.to_string())?;
    let display_path = params.path.clone();
    let max_depth = params.max_depth.unwrap_or(3).clamp(1, 6);

    tokio::task::spawn_blocking(move || extract_outline_sync(&resolved, &display_path, max_depth))
        .await
        .map_err(|e| format!("outline task failed: {e}"))?
}

fn extract_outline_sync(
    path: &Path,
    display_path: &str,
    max_depth: usize,
) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("failed to stat file: {e}"))?;
    if !meta.is_file() {
        return Err(format!("`{}` is not a regular file", path.display()));
    }
    if meta.len() > MAX_OUTLINE_FILE_BYTES {
        return Err(format!(
            "file `{}` is too large for outline ({} bytes; max {MAX_OUTLINE_FILE_BYTES} bytes)",
            path.display(),
            meta.len()
        ));
    }

    let lang = OutlineLang::from_path(path).ok_or_else(|| {
        format!(
            "unsupported file extension for `{}`; supported: rs, ts, tsx, js, jsx, py, go, md, toml",
            path.display()
        )
    })?;

    let modified = meta.modified().ok();
    let file_len = meta.len();
    let cache_key = OutlineCacheKey {
        path: path.to_path_buf(),
        max_depth,
    };
    if let Ok(cache) = outline_cache().lock()
        && let Some(hit) = cache.get(&cache_key, modified, file_len)
    {
        return Ok(format!(
            "{display_path} ({} lines, {})\n{}",
            hit.total_lines,
            hit.lang.label(),
            hit.body
        ));
    }

    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read UTF-8 source file: {e}"))?;
    let total_lines = src.lines().count();

    let entries = match lang.ts_language() {
        Some(ts_lang) => extract_tree_sitter(lang, ts_lang, &src, max_depth)?,
        None => extract_line_based(lang, &src, max_depth),
    };

    let body = format_outline_body(&entries);
    if modified.is_some()
        && let Ok(mut cache) = outline_cache().lock()
    {
        cache.insert(
            cache_key,
            OutlineCacheEntry {
                modified,
                file_len,
                total_lines,
                lang,
                body: body.clone(),
            },
        );
    }
    Ok(format!(
        "{display_path} ({total_lines} lines, {})\n{body}",
        lang.label()
    ))
}

fn extract_tree_sitter(
    lang: OutlineLang,
    ts_lang: Language,
    src: &str,
    max_depth: usize,
) -> Result<Vec<OutlineEntry>, String> {
    let tree = TS_PARSER.with(|cell| -> Result<tree_sitter::Tree, String> {
        let mut parser = cell.borrow_mut();
        parser
            .set_language(&ts_lang)
            .map_err(|e| format!("failed to load tree-sitter grammar: {e}"))?;
        parser
            .parse(src, None)
            .ok_or_else(|| "tree-sitter failed to parse source file".to_string())
    })?;

    let mut entries = Vec::new();
    walk_children(lang, tree.root_node(), src, 0, max_depth, &mut entries);
    Ok(entries)
}

fn walk_children(
    lang: OutlineLang,
    parent: Node<'_>,
    src: &str,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<OutlineEntry>,
) {
    if depth >= max_depth || out.len() >= MAX_OUTLINE_ENTRIES {
        return;
    }
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        if out.len() >= MAX_OUTLINE_ENTRIES {
            break;
        }
        if let Some(desc) = classify_node(lang, child, src, depth) {
            out.push(OutlineEntry {
                depth,
                start_line: child.start_position().row + 1,
                end_line: child.end_position().row + 1,
                kind: desc.kind,
                name: desc.name,
            });
            if desc.recurse && depth + 1 < max_depth {
                walk_children(lang, child, src, depth + 1, max_depth, out);
            }
        } else if is_container_node(child.kind()) {
            walk_children(lang, child, src, depth, max_depth, out);
        }
    }
}

fn is_container_node(kind: &str) -> bool {
    matches!(
        kind,
        "declaration_list"
            | "class_body"
            | "statement_block"
            | "block"
            | "export_statement"
            | "decorated_definition"
            | "type_declaration"
            | "ambient_declaration"
            | "module"
            | "internal_module"
    )
}

fn classify_node(lang: OutlineLang, node: Node<'_>, src: &str, depth: usize) -> Option<SymbolDesc> {
    match lang {
        OutlineLang::Rust => classify_rust(node, src),
        OutlineLang::TypeScript | OutlineLang::Tsx | OutlineLang::JavaScript => {
            classify_js_ts(node, src, depth)
        }
        OutlineLang::Python => classify_python(node, src),
        OutlineLang::Go => classify_go(node, src),
        OutlineLang::Markdown | OutlineLang::Toml => None,
    }
}

fn classify_rust(node: Node<'_>, src: &str) -> Option<SymbolDesc> {
    match node.kind() {
        "mod_item" => named("mod", node, src, true),
        "struct_item" => named("struct", node, src, false),
        "enum_item" => named("enum", node, src, false),
        "trait_item" => named("trait", node, src, true),
        "impl_item" => Some(SymbolDesc {
            kind: "impl",
            name: rust_impl_label(node, src),
            recurse: true,
        }),
        "function_item" | "function_signature_item" => named("fn", node, src, false),
        "type_item" => named("type", node, src, false),
        "const_item" => named("const", node, src, false),
        "static_item" => named("static", node, src, false),
        "macro_definition" => named("macro", node, src, false),
        _ => None,
    }
}

fn rust_impl_label(node: Node<'_>, src: &str) -> String {
    let ty = field_text(node, "type", src).unwrap_or("_");
    match field_text(node, "trait", src) {
        Some(tr) => format!("{tr} for {ty}"),
        None => ty.to_string(),
    }
}

fn classify_js_ts(node: Node<'_>, src: &str, depth: usize) -> Option<SymbolDesc> {
    match node.kind() {
        "class_declaration" | "abstract_class_declaration" => named("class", node, src, true),
        "interface_declaration" => named("interface", node, src, false),
        "type_alias_declaration" => named("type", node, src, false),
        "enum_declaration" => named("enum", node, src, false),
        "function_declaration" | "generator_function_declaration" => named("fn", node, src, false),
        "method_definition" => named("method", node, src, false),
        "lexical_declaration" | "variable_declaration" if depth == 0 => {
            extract_top_level_arrow_fn(node, src)
        }
        _ => None,
    }
}

fn extract_top_level_arrow_fn(node: Node<'_>, src: &str) -> Option<SymbolDesc> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() != "variable_declarator" {
            continue;
        }
        let value = child.child_by_field_name("value")?;
        if matches!(value.kind(), "arrow_function" | "function_expression") {
            let name = field_text(child, "name", src)?;
            return Some(SymbolDesc {
                kind: "const fn",
                name: name.to_string(),
                recurse: false,
            });
        }
    }
    None
}

fn classify_python(node: Node<'_>, src: &str) -> Option<SymbolDesc> {
    match node.kind() {
        "class_definition" => named("class", node, src, true),
        "function_definition" => named("def", node, src, false),
        _ => None,
    }
}

fn classify_go(node: Node<'_>, src: &str) -> Option<SymbolDesc> {
    match node.kind() {
        "function_declaration" => named("fn", node, src, false),
        "method_declaration" => {
            let name = field_text(node, "name", src)?;
            let recv = field_text(node, "receiver", src)
                .map(|r| format!("{r} "))
                .unwrap_or_default();
            Some(SymbolDesc {
                kind: "method",
                name: format!("{recv}{name}"),
                recurse: false,
            })
        }
        "type_spec" => named("type", node, src, false),
        _ => None,
    }
}

fn named(kind: &'static str, node: Node<'_>, src: &str, recurse: bool) -> Option<SymbolDesc> {
    let name = field_text(node, "name", src)?;
    Some(SymbolDesc {
        kind,
        name: name.to_string(),
        recurse,
    })
}

fn field_text<'a>(node: Node<'_>, field: &str, src: &'a str) -> Option<&'a str> {
    let child = node.child_by_field_name(field)?;
    child.utf8_text(src.as_bytes()).ok().map(str::trim)
}

fn extract_line_based(lang: OutlineLang, src: &str, max_depth: usize) -> Vec<OutlineEntry> {
    let mut entries = Vec::new();
    for (idx, line) in src.lines().enumerate() {
        if entries.len() >= MAX_OUTLINE_ENTRIES {
            break;
        }
        let trimmed = line.trim();
        let line_no = idx + 1;
        match lang {
            OutlineLang::Markdown => {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
                    let depth = hashes - 1;
                    if depth < max_depth {
                        entries.push(OutlineEntry {
                            depth,
                            start_line: line_no,
                            end_line: line_no,
                            kind: "heading",
                            name: trimmed[hashes..].trim().to_string(),
                        });
                    }
                }
            }
            OutlineLang::Toml
                if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() > 2 =>
            {
                entries.push(OutlineEntry {
                    depth: 0,
                    start_line: line_no,
                    end_line: line_no,
                    kind: "section",
                    name: trimmed.to_string(),
                });
            }
            _ => {}
        }
    }
    entries
}

fn format_outline_body(entries: &[OutlineEntry]) -> String {
    let mut out = String::new();
    if entries.is_empty() {
        out.push_str("(no symbols found)\n");
        return out;
    }

    for entry in entries {
        let indent = "  ".repeat(entry.depth);
        let span = if entry.start_line == entry.end_line {
            format!("L{}", entry.start_line)
        } else {
            format!("L{}-{}", entry.start_line, entry.end_line)
        };
        out.push_str(&format!(
            "{indent}{span:<10} {} {}\n",
            entry.kind, entry.name
        ));
    }
    if entries.len() >= MAX_OUTLINE_ENTRIES {
        out.push_str(&format!(
            "... [truncated at {MAX_OUTLINE_ENTRIES} symbols]\n"
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn extracts_rust_typescript_python_go_and_markdown_outlines() {
        let dir = TempDir::new().expect("tempdir");
        std::fs::write(
            dir.path().join("demo.rs"),
            "pub struct Foo;\nimpl Foo {\n    pub fn bar(&self) {}\n}\npub fn baz() {}\n",
        )
        .expect("write rs");
        std::fs::write(
            dir.path().join("demo.tsx"),
            "export interface Props { id: string }\nexport class Panel { render() {} }\nexport const run = () => {};\n",
        )
        .expect("write tsx");
        std::fs::write(
            dir.path().join("demo.py"),
            "class Worker:\n    def step(self):\n        pass\n\ndef main():\n    pass\n",
        )
        .expect("write py");
        std::fs::write(
            dir.path().join("demo.go"),
            "package main\ntype Server struct{}\nfunc (s *Server) Start() {}\nfunc main() {}\n",
        )
        .expect("write go");
        std::fs::write(dir.path().join("README.md"), "# Title\n## Setup\n").expect("write md");

        let sandbox = WorkspaceSandbox::new(vec![dir.path().to_path_buf()]).expect("sandbox");

        let rs = file_outline_impl(
            &sandbox,
            &FileOutlineParams {
                path: "demo.rs".into(),
                max_depth: None,
            },
        )
        .await
        .expect("rs outline");
        assert!(rs.contains("struct Foo"));
        assert!(rs.contains("impl Foo"));
        assert!(rs.contains("  L3"));
        assert!(rs.contains("fn bar"));
        assert!(rs.contains("fn baz"));

        let tsx = file_outline_impl(
            &sandbox,
            &FileOutlineParams {
                path: "demo.tsx".into(),
                max_depth: None,
            },
        )
        .await
        .expect("tsx outline");
        assert!(tsx.contains("interface Props"));
        assert!(tsx.contains("class Panel"));
        assert!(tsx.contains("method render"));
        assert!(tsx.contains("const fn run"));

        let py = file_outline_impl(
            &sandbox,
            &FileOutlineParams {
                path: "demo.py".into(),
                max_depth: None,
            },
        )
        .await
        .expect("py outline");
        assert!(py.contains("class Worker"));
        assert!(py.contains("def step"));
        assert!(py.contains("def main"));

        let go = file_outline_impl(
            &sandbox,
            &FileOutlineParams {
                path: "demo.go".into(),
                max_depth: None,
            },
        )
        .await
        .expect("go outline");
        assert!(go.contains("type Server"));
        assert!(go.contains("method (s *Server) Start"));
        assert!(go.contains("fn main"));

        let md = file_outline_impl(
            &sandbox,
            &FileOutlineParams {
                path: "README.md".into(),
                max_depth: None,
            },
        )
        .await
        .expect("md outline");
        assert!(md.contains("heading Title"));
        assert!(md.contains("heading Setup"));
    }
}

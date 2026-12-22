use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::Node;

use crate::analyzer::{
    PythonAliasRecord, PythonCallSite, PythonRefSite, Relationship, Symbol, node_text,
    normalize_rel_path, normalize_signature, resolve_import_path,
};
use crate::storage::hash;

pub fn extract_call_target_v2(n: Node, src: &[u8], lang: &str) -> Option<String> {
    if crate::analyzer::is_inside_decorator_pub(n) {
        return None;
    }
    match lang {
        "typescript" | "javascript" => {
            if n.kind() == "call_expression" {
                if let Some(func) = n.child_by_field_name("function") {
                    if func.kind() == "identifier" {
                        let name = node_text(func, src);
                        if name == "require" || name == "import" {
                            return None;
                        }
                        return Some(name);
                    } else if func.kind() == "import" {
                        return None;
                    } else if func.kind() == "member_expression" {
                        let prop = func
                            .child_by_field_name("property")
                            .map(|p| node_text(p, src))
                            .unwrap_or_default();
                        if prop.is_empty() {
                            return None;
                        }
                        if let Some(obj) = func.child_by_field_name("object") {
                            if obj.kind() == "member_expression" {
                                if let Some(q) = obj
                                    .child_by_field_name("property")
                                    .map(|p| node_text(p, src))
                                    .filter(|p| !p.is_empty() && p != "this" && p != "super")
                                {
                                    return Some(format!("{q}.{prop}"));
                                }
                            }
                        }
                        return Some(prop);
                    }
                }
            }
        }
        "python" => {
            if n.kind() == "call" {
                if let Some(func) = n.child_by_field_name("function") {
                    if func.kind() == "identifier" {
                        return Some(node_text(func, src));
                    } else if func.kind() == "attribute" {
                        let attr = func
                            .child_by_field_name("attribute")
                            .map(|a| node_text(a, src))
                            .unwrap_or_default();
                        if !attr.is_empty() {
                            return Some(attr);
                        }
                    }
                }
            }
        }
        "rust" => {
            if n.kind() == "call_expression" {
                if let Some(func) = n.child_by_field_name("function") {
                    if func.kind() == "identifier" || func.kind() == "scoped_identifier" {
                        return Some(node_text(func, src));
                    } else if func.kind() == "field_expression" {
                        let field = func
                            .child_by_field_name("field")
                            .map(|f| node_text(f, src))
                            .unwrap_or_default();
                        if field.is_empty() {
                            return None;
                        }
                        if let Some(val) = func.child_by_field_name("value") {
                            let val_txt = node_text(val, src);
                            if val_txt == "self" {
                                return Some(field);
                            }
                            if val.kind() == "identifier"
                                && !val_txt.is_empty()
                                && val_txt.len() <= 40
                            {
                                return Some(format!("{val_txt}.{field}"));
                            }
                        }
                        return Some(field);
                    } else if func.kind() == "generic_function" {
                        if let Some(gf) = func.child_by_field_name("function") {
                            return Some(node_text(gf, src));
                        }
                    }
                }
            } else if n.kind() == "method_call_expression" {
                if let Some(name_node) = n
                    .child_by_field_name("name")
                    .or_else(|| n.child_by_field_name("method"))
                {
                    let text = node_text(name_node, src);
                    if !text.is_empty() {
                        return Some(text);
                    }
                }
                let mut cursor = n.walk();
                for child in n.children(&mut cursor) {
                    if child.kind() == "field_identifier" {
                        let text = node_text(child, src);
                        if !text.is_empty() {
                            return Some(text);
                        }
                    }
                }
            } else if n.kind() == "macro_invocation" {
                if let Some(mac) = n.child_by_field_name("macro") {
                    let txt = node_text(mac, src);
                    if !matches!(
                        txt.as_str(),
                        "println"
                            | "eprintln"
                            | "format"
                            | "vec"
                            | "assert"
                            | "assert_eq"
                            | "assert_ne"
                            | "debug_assert"
                    ) {
                        return Some(txt);
                    }
                }
            }
        }
        "java" => {
            if n.kind() == "method_invocation" {
                if let Some(name) = n.child_by_field_name("name") {
                    return Some(node_text(name, src));
                }
            }
        }
        "csharp" => {
            if n.kind() == "invocation_expression" {
                // tree-sitter-c-sharp 0.23.5 uses field "function" (older grammars used "expression")
                if let Some(expr) = n
                    .child_by_field_name("function")
                    .or_else(|| n.child_by_field_name("expression"))
                {
                    if expr.kind() == "identifier" {
                        return Some(node_text(expr, src));
                    } else if expr.kind() == "generic_name" {
                        return extract_simple_type_name(expr, src);
                    } else if expr.kind() == "member_access_expression" {
                        if let Some(name) = expr
                            .child_by_field_name("name")
                            .and_then(|nm| extract_simple_type_name(nm, src))
                        {
                            if !name.is_empty() {
                                return Some(name);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    None
}

fn is_primitive_or_builtin(name: &str, lang: &str) -> bool {
    let clean = name.trim();
    if clean.is_empty() || clean.len() > 80 {
        return true;
    }
    match lang {
        "csharp" => matches!(
            clean,
            "int"
                | "uint"
                | "long"
                | "ulong"
                | "short"
                | "ushort"
                | "byte"
                | "sbyte"
                | "bool"
                | "string"
                | "char"
                | "float"
                | "double"
                | "decimal"
                | "void"
                | "object"
                | "var"
                | "dynamic"
                | "Task"
                | "ValueTask"
                | "List"
                | "IList"
                | "IEnumerable"
                | "ICollection"
                | "IReadOnlyList"
                | "Dictionary"
                | "IDictionary"
                | "HashSet"
                | "CancellationToken"
                | "Exception"
                | "Guid"
                | "DateTime"
                | "DateTimeOffset"
                | "TimeSpan"
        ),
        "typescript" | "javascript" => matches!(
            clean,
            "string"
                | "number"
                | "boolean"
                | "void"
                | "any"
                | "unknown"
                | "never"
                | "null"
                | "undefined"
                | "object"
                | "symbol"
                | "bigint"
                | "Promise"
                | "Record"
                | "Array"
                | "ReadonlyArray"
                | "Partial"
                | "Required"
                | "Readonly"
                | "Pick"
                | "Omit"
                | "Map"
                | "Set"
                | "Date"
                | "Error"
        ),
        "python" => matches!(
            clean,
            "str"
                | "int"
                | "float"
                | "bool"
                | "bytes"
                | "None"
                | "Any"
                | "object"
                | "list"
                | "dict"
                | "set"
                | "tuple"
                | "List"
                | "Dict"
                | "Set"
                | "Tuple"
                | "Optional"
                | "Union"
                | "Sequence"
                | "Mapping"
                | "Callable"
                | "Iterable"
                | "Iterator"
                | "Type"
                | "Final"
                | "Literal"
                | "ClassVar"
        ),
        "rust" => matches!(
            clean,
            "i8" | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "Self"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Arc"
                | "Rc"
                | "HashMap"
                | "HashSet"
                | "BTreeMap"
                | "BTreeSet"
                | "VecDeque"
                | "Path"
                | "PathBuf"
                | "Send"
                | "Sync"
                | "Sized"
                | "Clone"
                | "Copy"
                | "Debug"
                | "Display"
                | "Default"
                | "PartialEq"
                | "Eq"
                | "PartialOrd"
                | "Ord"
                | "Hash"
                | "Serialize"
                | "Deserialize"
                | "Connection"
        ),
        _ => false,
    }
}

pub fn is_known_external_package(spec: &str, lang: &str) -> bool {
    let clean = spec.trim();
    if clean.is_empty() {
        return false;
    }
    match lang {
        "csharp" => {
            let root_ns = clean.split('.').next().unwrap_or("");
            matches!(
                root_ns,
                "System"
                    | "Microsoft"
                    | "Xunit"
                    | "NUnit"
                    | "Moq"
                    | "FluentAssertions"
                    | "Newtonsoft"
                    | "Serilog"
            )
        }
        "python" => {
            if clean.starts_with('.') {
                return false;
            }
            let root_pkg = clean.split('.').next().unwrap_or("");
            matches!(
                root_pkg,
                "os" | "sys"
                    | "re"
                    | "json"
                    | "math"
                    | "time"
                    | "datetime"
                    | "pathlib"
                    | "typing"
                    | "dataclasses"
                    | "collections"
                    | "itertools"
                    | "functools"
                    | "asyncio"
                    | "uuid"
                    | "hashlib"
                    | "sqlite3"
                    | "unittest"
                    | "pytest"
                    | "logging"
                    | "enum"
                    | "abc"
                    | "contextlib"
                    | "io"
                    | "copy"
                    | "shutil"
                    | "subprocess"
                    | "tempfile"
                    | "urllib"
                    | "http"
                    | "pydantic"
                    | "fastapi"
                    | "flask"
                    | "django"
                    | "sqlalchemy"
                    | "numpy"
                    | "pandas"
                    | "requests"
            )
        }
        "rust" => {
            if clean.starts_with("crate::")
                || clean.starts_with("super::")
                || clean.starts_with("self::")
                || clean.ends_with(".rs")
            {
                return false;
            }
            let root_crate = clean.split("::").next().unwrap_or("");
            matches!(
                root_crate,
                "std"
                    | "core"
                    | "alloc"
                    | "serde"
                    | "serde_json"
                    | "anyhow"
                    | "thiserror"
                    | "tokio"
                    | "clap"
                    | "rusqlite"
                    | "chrono"
                    | "uuid"
                    | "regex"
                    | "tree_sitter"
                    | "sha2"
                    | "ignore"
                    | "log"
                    | "tracing"
            )
        }
        "typescript" | "javascript" => {
            if clean.starts_with('.') || clean.starts_with('/') {
                return false;
            }
            crate::analyzer::is_external_target(clean)
        }
        _ => crate::analyzer::is_external_target(clean),
    }
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceManifestInfo {
    /// Rust workspace crate name (hyphen normalized to `_`) -> relative dir (`""` for root)
    pub rust_crate_dirs: std::collections::BTreeMap<String, String>,
    /// JS/TS workspace package name -> optional relative main/entry file
    pub js_package_entries: std::collections::BTreeMap<String, Option<String>>,
    /// Internal C# root/project namespaces from `.csproj` files
    pub csharp_namespaces: std::collections::BTreeSet<String>,
}

impl WorkspaceManifestInfo {
    /// Returns true when `spec` refers to a package, crate, or namespace owned by this repository.
    pub fn owns_specifier(&self, spec: &str, lang: &str) -> bool {
        let clean = spec.trim().replace('\\', "/");
        if clean.is_empty() {
            return false;
        }
        let head = clean.split("::").next().unwrap_or(&clean);
        match lang {
            "rust" => self.rust_crate_dirs.contains_key(&head.replace('-', "_")),
            "typescript" | "javascript" => self.js_package_matches(head),
            "csharp" => self.csharp_ns_matches(head),
            "" => {
                self.rust_crate_dirs.contains_key(&head.replace('-', "_"))
                    || self.js_package_matches(head)
                    || self.csharp_ns_matches(head)
            }
            _ => false,
        }
    }

    fn js_package_matches(&self, spec: &str) -> bool {
        if self.js_package_entries.contains_key(spec) {
            return true;
        }
        self.js_package_entries
            .keys()
            .any(|pkg| spec.starts_with(&format!("{pkg}/")))
    }

    fn csharp_ns_matches(&self, ns: &str) -> bool {
        self.csharp_namespaces
            .iter()
            .any(|root| ns == root || ns.starts_with(&format!("{root}.")))
    }
}

fn parse_cargo_package_name(text: &str) -> Option<String> {
    let mut in_pkg = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or(raw).trim();
        if line.starts_with('[') {
            in_pkg = line == "[package]";
            continue;
        }
        if in_pkg {
            if let Some(rest) = line.strip_prefix("name") {
                if let Some(val) = rest.trim().strip_prefix('=') {
                    let clean = val.trim().trim_matches(|c| c == '"' || c == '\'');
                    if !clean.is_empty() {
                        return Some(clean.replace('-', "_"));
                    }
                }
            }
        }
    }
    None
}

fn parse_cargo_workspace_members(text: &str) -> Vec<String> {
    let mut members = Vec::new();
    let mut in_ws = false;
    let mut collecting = false;
    let mut buf = String::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or(raw).trim();
        if line.starts_with('[') && !collecting {
            in_ws = line == "[workspace]";
            continue;
        }
        if !in_ws {
            continue;
        }
        if let Some(rest) = line.strip_prefix("members") {
            if let Some(val) = rest.trim().strip_prefix('=') {
                collecting = true;
                buf.push_str(val.trim());
            }
        } else if collecting {
            buf.push(' ');
            buf.push_str(line);
        }
        if collecting && buf.contains(']') {
            break;
        }
    }
    for part in buf.split(&['[', ']', ','][..]) {
        let m = part.trim().trim_matches(|c| c == '"' || c == '\'');
        if !m.is_empty() {
            members.push(m.replace('\\', "/"));
        }
    }
    members
}

fn parse_package_json_manifest(
    root: &Path,
    rel_dir: &str,
    info: &mut WorkspaceManifestInfo,
    workspaces_out: &mut Vec<String>,
) {
    let pkg_path = if rel_dir.is_empty() {
        root.join("package.json")
    } else {
        root.join(rel_dir).join("package.json")
    };
    let Ok(text) = std::fs::read_to_string(pkg_path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    if let Some(name) = val.get("name").and_then(|v| v.as_str()) {
        let entry = val.get("main").and_then(|v| v.as_str()).map(|m| {
            let clean = m.trim().trim_start_matches("./").replace('\\', "/");
            if rel_dir.is_empty() {
                clean
            } else {
                format!("{}/{}", rel_dir.trim_end_matches('/'), clean)
            }
        });
        info.js_package_entries.insert(name.to_string(), entry);
    }
    if let Some(ws) = val.get("workspaces") {
        let arr = ws
            .as_array()
            .or_else(|| ws.get("packages").and_then(|p| p.as_array()));
        if let Some(items) = arr {
            for item in items {
                if let Some(s) = item.as_str() {
                    workspaces_out.push(s.replace('\\', "/"));
                }
            }
        }
    }
}

fn expand_dir_glob(root: &Path, pattern: &str) -> Vec<String> {
    let pat = pattern.trim().trim_matches('/').replace('\\', "/");
    if let Some(prefix) = pat.strip_suffix("/*") {
        let dir = if prefix.is_empty() {
            root.to_path_buf()
        } else {
            root.join(prefix)
        };
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for ent in entries.flatten() {
                if ent.path().is_dir() {
                    if let Some(name) = ent.file_name().to_str() {
                        let rel = if prefix.is_empty() {
                            name.to_string()
                        } else {
                            format!("{prefix}/{name}")
                        };
                        out.push(rel);
                    }
                }
            }
        }
        out
    } else if !pat.contains('*') && !pat.is_empty() {
        vec![pat]
    } else {
        Vec::new()
    }
}

/// Inspects `Cargo.toml`, `package.json`, and `.csproj` manifests under `root` to determine
/// crates, npm/TS workspace packages, and internal C# project namespaces owned by this repository.
pub fn load_workspace_manifest_info(root: &Path) -> WorkspaceManifestInfo {
    let mut info = WorkspaceManifestInfo::default();

    // 1. Rust Cargo.toml & workspace members
    if let Ok(cargo_text) = std::fs::read_to_string(root.join("Cargo.toml")) {
        if let Some(name) = parse_cargo_package_name(&cargo_text) {
            info.rust_crate_dirs.insert(name, String::new());
        }
        for member in parse_cargo_workspace_members(&cargo_text) {
            for rel_dir in expand_dir_glob(root, &member) {
                if let Ok(sub_toml) =
                    std::fs::read_to_string(root.join(&rel_dir).join("Cargo.toml"))
                {
                    if let Some(sub_name) = parse_cargo_package_name(&sub_toml) {
                        info.rust_crate_dirs.insert(sub_name, rel_dir);
                    }
                }
            }
        }
        // Also inspect top-level crates/ or sibling path deps
        for sub_root in ["crates", "packages"] {
            if root.join(sub_root).is_dir() {
                for rel_dir in expand_dir_glob(root, &format!("{sub_root}/*")) {
                    if let Ok(sub_toml) =
                        std::fs::read_to_string(root.join(&rel_dir).join("Cargo.toml"))
                    {
                        if let Some(sub_name) = parse_cargo_package_name(&sub_toml) {
                            info.rust_crate_dirs.entry(sub_name).or_insert(rel_dir);
                        }
                    }
                }
            }
        }
    }

    // 2. Node/TypeScript package.json & workspaces
    let mut js_workspaces = Vec::new();
    parse_package_json_manifest(root, "", &mut info, &mut js_workspaces);
    for ws in js_workspaces {
        for rel_dir in expand_dir_glob(root, &ws) {
            let mut nested = Vec::new();
            parse_package_json_manifest(root, &rel_dir, &mut info, &mut nested);
        }
    }

    // 3. C# .csproj RootNamespace / stem discovery (bounded walk depth <= 3)
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir() {
                let name = ent.file_name().to_string_lossy().to_string();
                if !matches!(
                    name.as_str(),
                    ".git" | ".engram" | "bin" | "obj" | "node_modules" | "target"
                ) {
                    stack.push((p, depth + 1));
                }
            } else if p.extension().and_then(|e| e.to_str()) == Some("csproj") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    info.csharp_namespaces.insert(stem.to_string());
                }
                if let Ok(xml) = std::fs::read_to_string(&p) {
                    for line in xml.lines() {
                        let t = line.trim();
                        if let Some(rest) = t.strip_prefix("<RootNamespace>") {
                            if let Some(ns) = rest.strip_suffix("</RootNamespace>") {
                                let ns_t = ns.trim();
                                if !ns_t.is_empty() {
                                    info.csharp_namespaces.insert(ns_t.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    info
}

fn extract_simple_type_name(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "identifier" | "type_identifier" | "predefined_type" => {
            let txt = node_text(n, src).trim().to_string();
            if txt.is_empty() { None } else { Some(txt) }
        }
        "generic_name" => {
            // C#: first identifier child
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                if ch.kind() == "identifier" {
                    return Some(node_text(ch, src));
                }
            }
            None
        }
        "generic_type" | "nested_type_identifier" | "scoped_type_identifier" | "qualified_name" => {
            if let Some(nm) = n.child_by_field_name("name") {
                return extract_simple_type_name(nm, src);
            }
            let txt = node_text(n, src);
            let before_lt = txt.split('<').next().unwrap_or(&txt).trim();
            let tail = before_lt
                .rsplit('.')
                .next()
                .unwrap_or(before_lt)
                .rsplit("::")
                .next()
                .unwrap_or(before_lt)
                .trim();
            if tail.is_empty() {
                None
            } else {
                Some(tail.to_string())
            }
        }
        "member_expression" | "attribute" => {
            if let Some(prop) = n
                .child_by_field_name("property")
                .or_else(|| n.child_by_field_name("attribute"))
                .or_else(|| n.child_by_field_name("name"))
            {
                return Some(node_text(prop, src));
            }
            None
        }
        "primary_constructor_base_type" => n
            .child_by_field_name("type")
            .and_then(|t| extract_simple_type_name(t, src)),
        _ => {
            let txt = node_text(n, src);
            let clean = txt.split('<').next().unwrap_or(&txt).trim();
            if clean.is_empty() || clean.contains('\n') || clean.contains(' ') || clean.len() > 64 {
                None
            } else {
                let tail = clean
                    .rsplit('.')
                    .next()
                    .unwrap_or(clean)
                    .rsplit("::")
                    .next()
                    .unwrap_or(clean)
                    .trim();
                if tail.is_empty() {
                    None
                } else {
                    Some(tail.to_string())
                }
            }
        }
    }
}

fn is_rust_stdlib_path(raw: &str) -> bool {
    let clean = raw
        .trim()
        .trim_start_matches('&')
        .trim_start_matches("mut")
        .trim()
        .trim_start_matches("::");
    clean.starts_with("std::") || clean.starts_with("core::") || clean.starts_with("alloc::")
}

fn collect_type_names_recursive(n: Node, src: &[u8], lang: &str, out: &mut Vec<String>) {
    match n.kind() {
        "identifier" | "type_identifier" => {
            let txt = node_text(n, src).trim().to_string();
            if !is_primitive_or_builtin(&txt, lang) {
                out.push(txt);
            }
            return;
        }
        "generic_name" => {
            if let Some(base) = extract_simple_type_name(n, src) {
                if !is_primitive_or_builtin(&base, lang) {
                    out.push(base);
                }
            }
            if let Some(args) = n
                .children(&mut n.walk())
                .find(|c| c.kind() == "type_argument_list")
            {
                collect_type_names_recursive(args, src, lang, out);
            }
            return;
        }
        "generic_type" => {
            if let Some(nm) = n.child_by_field_name("name") {
                if !(lang == "rust" && is_rust_stdlib_path(&node_text(nm, src))) {
                    if let Some(base) = extract_simple_type_name(nm, src) {
                        if !is_primitive_or_builtin(&base, lang) {
                            out.push(base);
                        }
                    }
                }
            }
            if let Some(ta) = n.child_by_field_name("type_arguments") {
                collect_type_names_recursive(ta, src, lang, out);
            }
            return;
        }
        "scoped_type_identifier" | "nested_type_identifier" | "qualified_name" => {
            if lang == "rust" && is_rust_stdlib_path(&node_text(n, src)) {
                return;
            }
            if let Some(base) = extract_simple_type_name(n, src) {
                if !is_primitive_or_builtin(&base, lang) {
                    out.push(base);
                }
            }
            return;
        }
        "attribute" if lang == "python" => {
            if let Some(base) = extract_simple_type_name(n, src) {
                if !is_primitive_or_builtin(&base, lang) {
                    out.push(base);
                }
            }
            return;
        }
        _ => {}
    }
    let mut c = n.walk();
    for ch in n.children(&mut c) {
        if !matches!(ch.kind(), "predefined_type" | "primitive_type") {
            collect_type_names_recursive(ch, src, lang, out);
        }
    }
}

fn push_type_refs(
    type_node: Node,
    src: &[u8],
    path: &str,
    lang: &str,
    evidence: &str,
    line: usize,
    rels: &mut Vec<Relationship>,
) {
    let mut names = Vec::new();
    collect_type_names_recursive(type_node, src, lang, &mut names);
    let mut seen = HashSet::new();
    for name in names {
        if seen.insert(name.clone()) {
            rels.push(Relationship {
                source: path.into(),
                target: name,
                kind: "REFERENCES".into(),
                evidence: evidence.into(),
                confidence: 0.90,
                line,
                is_external: false,
            });
        }
    }
}

/// Extract structural, import, re-export, inheritance, implementation, and type-reference
/// relationships for a single AST node. Returns `true` if `visit_ast` should skip descending
/// into nested import nodes inside this subtree.
pub fn extract_node_relationships(
    n: Node,
    src: &[u8],
    path: &str,
    lang: &str,
    rels: &mut Vec<Relationship>,
) -> bool {
    let line = n.start_position().row + 1;
    match lang {
        "csharp" => extract_csharp_node(n, src, path, line, rels),
        "typescript" | "javascript" => extract_ts_node(n, src, path, line, rels),
        "python" => extract_python_node(n, src, path, line, rels),
        "rust" => extract_rust_node(n, src, path, line, rels),
        _ => {
            if n.kind().contains("import") {
                let raw = node_text(n, src);
                let spec = crate::analyzer::extract_import_specifier(&raw, lang);
                if !spec.is_empty() {
                    let target = resolve_import_path(path, &spec);
                    let is_ext = crate::analyzer::is_external_target(&target);
                    rels.push(Relationship {
                        source: path.into(),
                        target,
                        kind: "IMPORTS".into(),
                        evidence: "TREE_SITTER_IMPORT_SYNTAX".into(),
                        confidence: 0.99,
                        line,
                        is_external: is_ext,
                    });
                }
            }
            false
        }
    }
}

fn extract_csharp_node(
    n: Node,
    src: &[u8],
    path: &str,
    line: usize,
    rels: &mut Vec<Relationship>,
) -> bool {
    match n.kind() {
        "namespace_declaration" | "file_scoped_namespace_declaration" => {
            if let Some(name_node) = n.child_by_field_name("name") {
                let ns = node_text(name_node, src).trim().to_string();
                if !ns.is_empty() {
                    rels.push(Relationship {
                        source: path.into(),
                        target: ns,
                        kind: "DECLARES_MODULE".into(),
                        evidence: "TREE_SITTER_NAMESPACE_DECL".into(),
                        confidence: 0.99,
                        line,
                        is_external: false,
                    });
                }
            }
        }
        "using_directive" => {
            let raw = node_text(n, src);
            let mut clean = raw.trim().trim_end_matches(';').trim();
            if let Some(eq_idx) = clean.find('=') {
                clean = clean[eq_idx + 1..].trim();
            } else {
                if let Some(rest) = clean.strip_prefix("global ") {
                    clean = rest.trim();
                }
                if let Some(rest) = clean.strip_prefix("using ") {
                    clean = rest.trim();
                }
                if let Some(rest) = clean.strip_prefix("static ") {
                    clean = rest.trim();
                }
            }
            if !clean.is_empty() && !clean.contains(' ') && !clean.contains('(') {
                let is_ext = is_known_external_package(clean, "csharp");
                rels.push(Relationship {
                    source: path.into(),
                    target: clean.to_string(),
                    kind: "IMPORTS".into(),
                    evidence: "TREE_SITTER_USING_DIRECTIVE".into(),
                    confidence: 0.99,
                    line,
                    is_external: is_ext,
                });
            }
            return true;
        }
        "class_declaration"
        | "struct_declaration"
        | "record_declaration"
        | "interface_declaration" => {
            let is_interface = n.kind() == "interface_declaration";
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                if ch.kind() == "base_list" {
                    let mut bc = ch.walk();
                    for b in ch.named_children(&mut bc) {
                        if let Some(base_name) = extract_simple_type_name(b, src) {
                            if is_primitive_or_builtin(&base_name, "csharp") {
                                continue;
                            }
                            let looks_like_interface = base_name.starts_with('I')
                                && base_name
                                    .chars()
                                    .nth(1)
                                    .map(|c| c.is_ascii_uppercase())
                                    .unwrap_or(false);
                            let rel_kind = if is_interface || !looks_like_interface {
                                "INHERITS"
                            } else {
                                "IMPLEMENTS"
                            };
                            rels.push(Relationship {
                                source: path.into(),
                                target: base_name.clone(),
                                kind: rel_kind.into(),
                                evidence: "CSHARP_BASE_LIST".into(),
                                confidence: 0.95,
                                line: b.start_position().row + 1,
                                is_external: false,
                            });
                            // Also extract generic arguments in base list (e.g. IRepository<Order>)
                            let mut tc = b.walk();
                            for sub in b.children(&mut tc) {
                                if sub.kind() == "type_argument_list" {
                                    push_type_refs(
                                        sub,
                                        src,
                                        path,
                                        "csharp",
                                        "CSHARP_BASE_GENERIC_ARG",
                                        line,
                                        rels,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        "object_creation_expression" => {
            if let Some(ty) = n.child_by_field_name("type") {
                push_type_refs(
                    ty,
                    src,
                    path,
                    "csharp",
                    "CSHARP_OBJECT_CREATION",
                    line,
                    rels,
                );
            }
        }
        "parameter" | "property_declaration" => {
            if let Some(ty) = n.child_by_field_name("type") {
                push_type_refs(ty, src, path, "csharp", "CSHARP_TYPE_REF", line, rels);
            }
        }
        "method_declaration" => {
            if let Some(ret) = n
                .child_by_field_name("returns")
                .or_else(|| n.child_by_field_name("type"))
            {
                push_type_refs(ret, src, path, "csharp", "CSHARP_RETURN_TYPE", line, rels);
            }
        }
        "field_declaration" | "local_declaration_statement" => {
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                if ch.kind() == "variable_declaration" {
                    if let Some(ty) = ch.child_by_field_name("type") {
                        if node_text(ty, src) != "var" {
                            push_type_refs(ty, src, path, "csharp", "CSHARP_TYPE_REF", line, rels);
                        }
                    }
                }
            }
        }
        "invocation_expression" => {
            if let Some(expr) = n
                .child_by_field_name("function")
                .or_else(|| n.child_by_field_name("expression"))
            {
                let mut stack = vec![expr];
                while let Some(cur) = stack.pop() {
                    if cur.kind() == "generic_name" {
                        if let Some(args) = cur
                            .children(&mut cur.walk())
                            .find(|c| c.kind() == "type_argument_list")
                        {
                            push_type_refs(
                                args,
                                src,
                                path,
                                "csharp",
                                "CSHARP_TYPE_REF",
                                line,
                                rels,
                            );
                        }
                    } else {
                        let mut wc = cur.walk();
                        for ch in cur.named_children(&mut wc) {
                            stack.push(ch);
                        }
                    }
                }
            }
        }
        "member_access_expression" => {
            if let Some(lhs) = n.child_by_field_name("expression") {
                if lhs.kind() == "identifier" {
                    let ident = node_text(lhs, src);
                    let trimmed = ident.trim();
                    if trimmed
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_uppercase())
                        && !is_primitive_or_builtin(trimmed, "csharp")
                    {
                        rels.push(Relationship {
                            source: path.into(),
                            target: trimmed.to_string(),
                            kind: "REFERENCES".into(),
                            evidence: "CSHARP_TYPE_REF".into(),
                            confidence: 0.90,
                            line,
                            is_external: false,
                        });
                    }
                }
            }
        }
        _ => {}
    }
    false
}

fn extract_ts_node(
    n: Node,
    src: &[u8],
    path: &str,
    line: usize,
    rels: &mut Vec<Relationship>,
) -> bool {
    match n.kind() {
        "import_statement" => {
            if let Some(src_node) = n.child_by_field_name("source") {
                let raw = node_text(src_node, src);
                let spec = raw.trim_matches(|c| c == '\'' || c == '"' || c == ' ');
                if !spec.is_empty() {
                    let target = resolve_import_path(path, spec);
                    let is_ext = is_known_external_package(&target, "typescript");
                    rels.push(Relationship {
                        source: path.into(),
                        target: target.clone(),
                        kind: "IMPORTS".into(),
                        evidence: "TREE_SITTER_IMPORT_SYNTAX".into(),
                        confidence: 0.99,
                        line,
                        is_external: is_ext,
                    });

                    let mut cursor = n.walk();
                    for child in n.children(&mut cursor) {
                        if child.kind() == "import_clause" {
                            let mut ic_cursor = child.walk();
                            for ic_child in child.children(&mut ic_cursor) {
                                if ic_child.kind() == "identifier" {
                                    let def_sym = node_text(ic_child, src);
                                    if !def_sym.is_empty() && def_sym != "type" {
                                        rels.push(Relationship {
                                            source: path.into(),
                                            target: format!("{target}::{def_sym}"),
                                            kind: "IMPORTS_SYMBOL".into(),
                                            evidence: "TREE_SITTER_DEFAULT_IMPORT".into(),
                                            confidence: 0.96,
                                            line: ic_child.start_position().row + 1,
                                            is_external: is_ext,
                                        });
                                    }
                                } else if ic_child.kind() == "namespace_import" {
                                    let mut nsc = ic_child.walk();
                                    let alias_opt = ic_child
                                        .children(&mut nsc)
                                        .filter(|c| c.kind() == "identifier")
                                        .last()
                                        .map(|c| node_text(c, src));
                                    if let Some(ns_alias) = alias_opt {
                                        if !ns_alias.is_empty() {
                                            rels.push(Relationship {
                                                source: path.into(),
                                                target: format!("{target}::* AS {ns_alias}"),
                                                kind: "IMPORTS_SYMBOL".into(),
                                                evidence: "TREE_SITTER_NAMESPACE_IMPORT".into(),
                                                confidence: 0.96,
                                                line: ic_child.start_position().row + 1,
                                                is_external: is_ext,
                                            });
                                        }
                                    }
                                } else if ic_child.kind() == "named_imports" {
                                    let mut ni_cursor = ic_child.walk();
                                    for spec_node in ic_child.children(&mut ni_cursor) {
                                        if spec_node.kind() == "import_specifier" {
                                            let sym_name = spec_node
                                                .child_by_field_name("name")
                                                .map(|x| node_text(x, src))
                                                .unwrap_or_else(|| node_text(spec_node, src));
                                            if !sym_name.is_empty() && sym_name != "import" {
                                                rels.push(Relationship {
                                                    source: path.into(),
                                                    target: format!("{target}::{sym_name}"),
                                                    kind: "IMPORTS_SYMBOL".into(),
                                                    evidence: "TREE_SITTER_IMPORT_SPECIFIER".into(),
                                                    confidence: 0.99,
                                                    line: spec_node.start_position().row + 1,
                                                    is_external: is_ext,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            return true;
        }
        "export_statement" => {
            if let Some(src_node) = n.child_by_field_name("source") {
                let raw = node_text(src_node, src);
                let spec = raw.trim_matches(|c| c == '\'' || c == '"' || c == ' ');
                if !spec.is_empty() {
                    let target = resolve_import_path(path, spec);
                    let is_ext = is_known_external_package(&target, "typescript");
                    rels.push(Relationship {
                        source: path.into(),
                        target: target.clone(),
                        kind: "IMPORTS".into(),
                        evidence: "TREE_SITTER_REEXPORT".into(),
                        confidence: 0.99,
                        line,
                        is_external: is_ext,
                    });
                    let mut c = n.walk();
                    let mut has_clause = false;
                    for ch in n.children(&mut c) {
                        if ch.kind() == "export_clause" {
                            has_clause = true;
                            let mut ec = ch.walk();
                            for es in ch.children(&mut ec) {
                                if es.kind() == "export_specifier" {
                                    let sym_name = es
                                        .child_by_field_name("name")
                                        .map(|x| node_text(x, src))
                                        .unwrap_or_else(|| node_text(es, src));
                                    if !sym_name.is_empty() {
                                        rels.push(Relationship {
                                            source: path.into(),
                                            target: format!("{target}::{sym_name}"),
                                            kind: "IMPORTS_SYMBOL".into(),
                                            evidence: "TREE_SITTER_REEXPORT_SYMBOL".into(),
                                            confidence: 0.99,
                                            line: es.start_position().row + 1,
                                            is_external: is_ext,
                                        });
                                    }
                                }
                            }
                        } else if ch.kind() == "namespace_export" {
                            has_clause = true;
                            let mut nsc = ch.walk();
                            if let Some(ns_id) =
                                ch.children(&mut nsc).find(|x| x.kind() == "identifier")
                            {
                                let ns_name = node_text(ns_id, src);
                                if !ns_name.is_empty() {
                                    rels.push(Relationship {
                                        source: path.into(),
                                        target: format!("{target}::{ns_name}"),
                                        kind: "IMPORTS_SYMBOL".into(),
                                        evidence: "TREE_SITTER_REEXPORT_NAMESPACE".into(),
                                        confidence: 0.98,
                                        line: ch.start_position().row + 1,
                                        is_external: is_ext,
                                    });
                                }
                            }
                        }
                    }
                    if !has_clause {
                        rels.push(Relationship {
                            source: path.into(),
                            target: format!("{target}::*"),
                            kind: "IMPORTS_SYMBOL".into(),
                            evidence: "TREE_SITTER_REEXPORT_STAR".into(),
                            confidence: 0.96,
                            line,
                            is_external: is_ext,
                        });
                    }
                }
            }
        }
        "call_expression" => {
            if let Some(func) = n.child_by_field_name("function") {
                let ftxt = node_text(func, src);
                if ftxt == "require" || ftxt == "import" {
                    if let Some(args) = n.child_by_field_name("arguments") {
                        let mut ac = args.walk();
                        if let Some(first_str) = args.named_children(&mut ac).next() {
                            if first_str.kind() == "string" || first_str.kind() == "template_string"
                            {
                                let raw = node_text(first_str, src);
                                let spec = raw.trim_matches(|c| {
                                    c == '\'' || c == '"' || c == '`' || c == ' '
                                });
                                if !spec.is_empty() && !spec.contains("${") {
                                    let target = resolve_import_path(path, spec);
                                    let is_ext = is_known_external_package(&target, "typescript");
                                    rels.push(Relationship {
                                        source: path.into(),
                                        target,
                                        kind: "IMPORTS".into(),
                                        evidence: "DYNAMIC_OR_CJS_IMPORT".into(),
                                        confidence: 0.95,
                                        line,
                                        is_external: is_ext,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        "class_declaration" => {
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                if ch.kind() == "class_heritage" {
                    let mut hc = ch.walk();
                    for hchild in ch.named_children(&mut hc) {
                        if hchild.kind() == "extends_clause" {
                            if let Some(val) = hchild
                                .child_by_field_name("value")
                                .and_then(|v| extract_simple_type_name(v, src))
                            {
                                if !is_primitive_or_builtin(&val, "typescript") {
                                    rels.push(Relationship {
                                        source: path.into(),
                                        target: val,
                                        kind: "INHERITS".into(),
                                        evidence: "TS_CLASS_EXTENDS".into(),
                                        confidence: 0.98,
                                        line: hchild.start_position().row + 1,
                                        is_external: false,
                                    });
                                }
                            }
                        } else if hchild.kind() == "implements_clause" {
                            let mut ic = hchild.walk();
                            for iface in hchild.named_children(&mut ic) {
                                if let Some(iname) = extract_simple_type_name(iface, src) {
                                    if !is_primitive_or_builtin(&iname, "typescript") {
                                        rels.push(Relationship {
                                            source: path.into(),
                                            target: iname,
                                            kind: "IMPLEMENTS".into(),
                                            evidence: "TS_CLASS_IMPLEMENTS".into(),
                                            confidence: 0.98,
                                            line: iface.start_position().row + 1,
                                            is_external: false,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        "interface_declaration" => {
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                if ch.kind() == "extends_type_clause" {
                    let mut ec = ch.walk();
                    for ext_ty in ch.named_children(&mut ec) {
                        if let Some(name) = extract_simple_type_name(ext_ty, src) {
                            if !is_primitive_or_builtin(&name, "typescript") {
                                rels.push(Relationship {
                                    source: path.into(),
                                    target: name,
                                    kind: "INHERITS".into(),
                                    evidence: "TS_INTERFACE_EXTENDS".into(),
                                    confidence: 0.98,
                                    line: ext_ty.start_position().row + 1,
                                    is_external: false,
                                });
                            }
                        }
                    }
                }
            }
        }
        "new_expression" => {
            if let Some(ctor) = n.child_by_field_name("constructor") {
                if let Some(name) = extract_simple_type_name(ctor, src) {
                    if !is_primitive_or_builtin(&name, "typescript") {
                        rels.push(Relationship {
                            source: path.into(),
                            target: name,
                            kind: "REFERENCES".into(),
                            evidence: "TS_NEW_EXPRESSION".into(),
                            confidence: 0.94,
                            line,
                            is_external: false,
                        });
                    }
                }
            }
        }
        "type_annotation" => {
            push_type_refs(n, src, path, "typescript", "TS_TYPE_REF", line, rels);
        }
        "type_alias_declaration" => {
            if let Some(val) = n.child_by_field_name("value") {
                push_type_refs(val, src, path, "typescript", "TS_TYPE_REF", line, rels);
            }
        }
        _ => {}
    }
    false
}

fn extract_python_node(
    n: Node,
    src: &[u8],
    path: &str,
    line: usize,
    rels: &mut Vec<Relationship>,
) -> bool {
    match n.kind() {
        "import_statement" => {
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                let mod_name = if ch.kind() == "aliased_import" {
                    ch.child_by_field_name("name")
                        .map(|m| node_text(m, src))
                        .unwrap_or_default()
                } else if ch.kind() == "dotted_name" {
                    node_text(ch, src)
                } else {
                    String::new()
                };
                if !mod_name.is_empty() {
                    let is_ext = is_known_external_package(&mod_name, "python");
                    rels.push(Relationship {
                        source: path.into(),
                        target: mod_name,
                        kind: "IMPORTS".into(),
                        evidence: "PYTHON_IMPORT_STATEMENT".into(),
                        confidence: 0.99,
                        line,
                        is_external: is_ext,
                    });
                }
            }
            return true;
        }
        "import_from_statement" => {
            let mod_node = n.child_by_field_name("module_name");
            let mod_spec = mod_node
                .map(|m| node_text(m, src).trim().to_string())
                .unwrap_or_default();
            if !mod_spec.is_empty() {
                let is_rel = mod_spec.starts_with('.');
                let is_ext = if is_rel {
                    false
                } else {
                    is_known_external_package(&mod_spec, "python")
                };
                rels.push(Relationship {
                    source: path.into(),
                    target: mod_spec.clone(),
                    kind: "IMPORTS".into(),
                    evidence: "PYTHON_IMPORT_FROM".into(),
                    confidence: 0.99,
                    line,
                    is_external: is_ext,
                });

                let is_wildcard = {
                    let mut wc = n.walk();
                    let found = n.children(&mut wc).any(|ch| ch.kind() == "wildcard_import");
                    found
                };
                if is_wildcard {
                    let reexp_target = if is_rel {
                        let dots = mod_spec.chars().take_while(|&c| c == '.').count();
                        let rest = mod_spec[dots..].trim();
                        let mut parts: Vec<&str> = Path::new(path)
                            .parent()
                            .map(|p| {
                                p.components()
                                    .filter_map(|c| c.as_os_str().to_str())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for _ in 1..dots {
                            parts.pop();
                        }
                        if parts.is_empty() {
                            rest.to_string()
                        } else if rest.is_empty() {
                            parts.join(".")
                        } else {
                            format!("{}.{}", parts.join("."), rest)
                        }
                    } else {
                        mod_spec.clone()
                    };
                    if !reexp_target.is_empty() {
                        rels.push(Relationship {
                            source: path.into(),
                            target: reexp_target,
                            kind: "IMPORTS".into(),
                            evidence: "TREE_SITTER_REEXPORT".into(),
                            confidence: 0.97,
                            line,
                            is_external: is_ext,
                        });
                    }
                }

                let mut nc = n.walk();
                for name_node in n.children_by_field_name("name", &mut nc) {
                    let sym = if name_node.kind() == "aliased_import" {
                        name_node
                            .child_by_field_name("name")
                            .map(|x| node_text(x, src))
                            .unwrap_or_default()
                    } else {
                        node_text(name_node, src)
                    };
                    let sym_clean = sym.trim();
                    if !sym_clean.is_empty() {
                        rels.push(Relationship {
                            source: path.into(),
                            target: format!("{mod_spec}::{sym_clean}"),
                            kind: "IMPORTS_SYMBOL".into(),
                            evidence: "PYTHON_IMPORT_SYMBOL".into(),
                            confidence: 0.99,
                            line: name_node.start_position().row + 1,
                            is_external: is_ext,
                        });
                    }
                }
            }
            return true;
        }
        "class_definition" => {
            if let Some(supers) = n.child_by_field_name("superclasses") {
                let mut sc = supers.walk();
                for base in supers.named_children(&mut sc) {
                    if let Some(name) = extract_simple_type_name(base, src) {
                        if !is_primitive_or_builtin(&name, "python") {
                            rels.push(Relationship {
                                source: path.into(),
                                target: name,
                                kind: "INHERITS".into(),
                                evidence: "PYTHON_CLASS_BASE".into(),
                                confidence: 0.97,
                                line: base.start_position().row + 1,
                                is_external: false,
                            });
                        }
                    }
                }
            }
        }
        "type" => {
            push_type_refs(n, src, path, "python", "PYTHON_TYPE_ANNOTATION", line, rels);
        }
        "call" => {
            if let Some(func) = n.child_by_field_name("function") {
                let fn_txt = node_text(func, src);
                let tail = fn_txt.rsplit('.').next().unwrap_or("");
                if matches!(tail, "isinstance" | "issubclass" | "raises") {
                    if let Some(args) = n.child_by_field_name("arguments") {
                        let mut ac = args.walk();
                        for (idx, arg) in args.named_children(&mut ac).enumerate() {
                            if tail == "raises" || idx >= 1 {
                                push_type_refs(
                                    arg,
                                    src,
                                    path,
                                    "python",
                                    "PYTHON_RUNTIME_TYPE_CHECK",
                                    line,
                                    rels,
                                );
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    false
}

fn flatten_rust_use_tree(n: Node, src: &[u8], prefix: &str, out: &mut Vec<(String, bool)>) {
    match n.kind() {
        "identifier" | "crate" | "self" | "super" => {
            let seg = node_text(n, src).trim().to_string();
            if seg.is_empty() {
                return;
            }
            if seg == "self" && !prefix.is_empty() {
                out.push((prefix.to_string(), false));
                return;
            }
            let combined = if prefix.is_empty() {
                seg
            } else {
                format!("{prefix}::{seg}")
            };
            out.push((combined, true));
        }
        "scoped_identifier" => {
            let txt = node_text(n, src).trim().to_string();
            if txt.is_empty() {
                return;
            }
            let combined = if prefix.is_empty() {
                txt
            } else {
                format!("{prefix}::{txt}")
            };
            out.push((combined, true));
        }
        "use_as_clause" => {
            if let Some(path_node) = n.child_by_field_name("path") {
                flatten_rust_use_tree(path_node, src, prefix, out);
            }
        }
        "use_wildcard" => {
            let mut c = n.walk();
            let mut sub_prefix = prefix.to_string();
            for ch in n.named_children(&mut c) {
                let mut inner = Vec::new();
                flatten_rust_use_tree(ch, src, prefix, &mut inner);
                if let Some((first, _)) = inner.into_iter().next() {
                    sub_prefix = first;
                    break;
                }
            }
            if !sub_prefix.is_empty() {
                out.push((format!("{sub_prefix}::*"), false));
            }
        }
        "scoped_use_list" => {
            let base = if let Some(path_node) = n.child_by_field_name("path") {
                let pt = node_text(path_node, src).trim().to_string();
                if prefix.is_empty() {
                    pt
                } else {
                    format!("{prefix}::{pt}")
                }
            } else {
                prefix.to_string()
            };
            if let Some(list) = n.child_by_field_name("list") {
                flatten_rust_use_tree(list, src, &base, out);
            }
        }
        "use_list" => {
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                flatten_rust_use_tree(ch, src, prefix, out);
            }
        }
        _ => {
            let txt = node_text(n, src).trim().to_string();
            if !txt.is_empty() && !txt.contains('{') {
                let combined = if prefix.is_empty() {
                    txt
                } else {
                    format!("{prefix}::{txt}")
                };
                out.push((combined, true));
            }
        }
    }
}

fn extract_rust_node(
    n: Node,
    src: &[u8],
    path: &str,
    line: usize,
    rels: &mut Vec<Relationship>,
) -> bool {
    match n.kind() {
        "use_declaration" => {
            let is_pub_use = {
                let mut vc = n.walk();
                let found = n.children(&mut vc).any(|ch| {
                    ch.kind() == "visibility_modifier"
                        && node_text(ch, src).trim().starts_with("pub")
                });
                found
            };
            if let Some(arg) = n.child_by_field_name("argument") {
                let mut entries = Vec::new();
                flatten_rust_use_tree(arg, src, "", &mut entries);
                for (use_path, has_leaf) in entries {
                    let is_ext = is_known_external_package(&use_path, "rust");
                    rels.push(Relationship {
                        source: path.into(),
                        target: use_path.clone(),
                        kind: "IMPORTS".into(),
                        evidence: "TREE_SITTER_USE_DECLARATION".into(),
                        confidence: 0.99,
                        line,
                        is_external: is_ext,
                    });
                    if is_pub_use {
                        if use_path.ends_with("::*") {
                            rels.push(Relationship {
                                source: path.into(),
                                target: use_path.clone(),
                                kind: "IMPORTS".into(),
                                evidence: "TREE_SITTER_REEXPORT_STAR".into(),
                                confidence: 0.97,
                                line,
                                is_external: is_ext,
                            });
                        } else if has_leaf && use_path.contains("::") {
                            rels.push(Relationship {
                                source: path.into(),
                                target: use_path.clone(),
                                kind: "IMPORTS_SYMBOL".into(),
                                evidence: "TREE_SITTER_REEXPORT_SYMBOL".into(),
                                confidence: 0.97,
                                line,
                                is_external: is_ext,
                            });
                        }
                    }
                    if has_leaf && use_path.contains("::") {
                        rels.push(Relationship {
                            source: path.into(),
                            target: use_path,
                            kind: "IMPORTS_SYMBOL".into(),
                            evidence: "TREE_SITTER_USE_SYMBOL".into(),
                            confidence: 0.96,
                            line,
                            is_external: is_ext,
                        });
                    }
                }
            }
            return true;
        }
        "call_expression" => {
            if let Some(func) = n.child_by_field_name("function") {
                if func.kind() == "scoped_identifier" {
                    let full = node_text(func, src);
                    if !is_rust_stdlib_path(&full) {
                        if let Some((qual, _method)) = full.rsplit_once("::") {
                            let type_seg = qual.rsplit("::").next().unwrap_or(qual).trim();
                            if type_seg
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_ascii_uppercase())
                                && !is_primitive_or_builtin(type_seg, "rust")
                                && !matches!(
                                    type_seg,
                                    "Self"
                                        | "Default"
                                        | "Clone"
                                        | "From"
                                        | "Into"
                                        | "TryFrom"
                                        | "TryInto"
                                        | "AsRef"
                                        | "Deref"
                                )
                            {
                                rels.push(Relationship {
                                    source: path.into(),
                                    target: type_seg.to_string(),
                                    kind: "REFERENCES".into(),
                                    evidence: "RUST_TYPE_REF".into(),
                                    confidence: 0.92,
                                    line,
                                    is_external: false,
                                });
                            }
                        }
                    }
                }
            }
        }
        "scoped_identifier" => {
            if n.parent().is_some_and(|p| p.kind() == "arguments") {
                let full = node_text(n, src);
                if !is_rust_stdlib_path(&full) {
                    if let Some((qual, item)) = full.rsplit_once("::") {
                        let item_trim = item.trim();
                        let type_seg = qual.rsplit("::").next().unwrap_or(qual).trim();
                        if item_trim
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_lowercase())
                            && type_seg
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_ascii_uppercase())
                            && !is_primitive_or_builtin(type_seg, "rust")
                            && !matches!(
                                type_seg,
                                "Self"
                                    | "Default"
                                    | "Clone"
                                    | "From"
                                    | "Into"
                                    | "TryFrom"
                                    | "TryInto"
                                    | "AsRef"
                                    | "Deref"
                            )
                        {
                            rels.push(Relationship {
                                source: path.into(),
                                target: type_seg.to_string(),
                                kind: "REFERENCES".into(),
                                evidence: "RUST_TYPE_REF".into(),
                                confidence: 0.90,
                                line,
                                is_external: false,
                            });
                        }
                    }
                }
            }
        }
        "mod_item" => {
            if n.child_by_field_name("body").is_none() {
                if let Some(name_node) = n.child_by_field_name("name") {
                    let mod_name = node_text(name_node, src).trim().to_string();
                    if !mod_name.is_empty() {
                        rels.push(Relationship {
                            source: path.into(),
                            target: format!("mod::{mod_name}"),
                            kind: "IMPORTS".into(),
                            evidence: "RUST_MOD_DECLARATION".into(),
                            confidence: 0.99,
                            line,
                            is_external: false,
                        });
                    }
                }
            }
        }
        "impl_item" => {
            if let Some(tr) = n.child_by_field_name("trait") {
                if let Some(tr_name) = extract_simple_type_name(tr, src) {
                    if !is_primitive_or_builtin(&tr_name, "rust") {
                        rels.push(Relationship {
                            source: path.into(),
                            target: tr_name,
                            kind: "IMPLEMENTS".into(),
                            evidence: "RUST_IMPL_TRAIT".into(),
                            confidence: 0.98,
                            line,
                            is_external: false,
                        });
                    }
                }
            }
            if let Some(ty) = n.child_by_field_name("type") {
                push_type_refs(ty, src, path, "rust", "RUST_IMPL_TARGET", line, rels);
            }
        }
        "trait_item" => {
            if let Some(bounds) = n.child_by_field_name("bounds") {
                let mut bc = bounds.walk();
                for ch in bounds.named_children(&mut bc) {
                    if let Some(bname) = extract_simple_type_name(ch, src) {
                        if !is_primitive_or_builtin(&bname, "rust") {
                            rels.push(Relationship {
                                source: path.into(),
                                target: bname,
                                kind: "INHERITS".into(),
                                evidence: "RUST_TRAIT_BOUNDS".into(),
                                confidence: 0.96,
                                line: ch.start_position().row + 1,
                                is_external: false,
                            });
                        }
                    }
                }
            }
        }
        "field_declaration" | "parameter" => {
            if let Some(ty) = n.child_by_field_name("type") {
                push_type_refs(ty, src, path, "rust", "RUST_TYPE_REF", line, rels);
            }
        }
        "ordered_field_declaration_list" | "trait_bounds" => {
            push_type_refs(n, src, path, "rust", "RUST_TYPE_REF", line, rels);
        }
        "function_item" => {
            if let Some(ret) = n.child_by_field_name("return_type") {
                push_type_refs(ret, src, path, "rust", "RUST_RETURN_TYPE", line, rels);
            }
        }
        "macro_invocation" => {
            let mut mw = n.walk();
            let tt_opt = n.named_children(&mut mw).find(|c| c.kind() == "token_tree");
            if let Some(tt) = tt_opt {
                static MACRO_CALL_RE: std::sync::OnceLock<regex::Regex> =
                    std::sync::OnceLock::new();
                let re = MACRO_CALL_RE.get_or_init(|| {
                    regex::Regex::new(r"([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)\s*\(")
                        .expect("valid macro call regex")
                });
                let tt_text = node_text(tt, src);
                let mut seen_targets: HashSet<String> = HashSet::new();
                for cap in re.captures_iter(&tt_text) {
                    let target = cap[1].trim();
                    if target.is_empty()
                        || is_primitive_or_builtin(target, "rust")
                        || matches!(
                            target,
                            "if" | "for"
                                | "while"
                                | "match"
                                | "loop"
                                | "return"
                                | "Some"
                                | "Ok"
                                | "Err"
                        )
                    {
                        continue;
                    }
                    if !is_rust_stdlib_path(target) && seen_targets.insert(target.to_string()) {
                        rels.push(Relationship {
                            source: path.into(),
                            target: target.to_string(),
                            kind: "CALLS".into(),
                            evidence: "RUST_MACRO_CALL".into(),
                            confidence: 0.88,
                            line: tt.start_position().row + 1,
                            is_external: is_known_external_package(target, "rust"),
                        });
                    }
                }
            }
        }
        _ => {}
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestFileRole {
    TestSuite,
    SharedFixtureOrHelper,
    Production,
}

pub fn classify_test_role(rel_path: &str) -> TestFileRole {
    let norm = rel_path.replace('\\', "/");
    let lower = norm.to_ascii_lowercase();
    let segs: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    let file_name = segs.last().copied().unwrap_or("");
    if file_name.is_empty() {
        return TestFileRole::Production;
    }

    let in_test_dir = segs[..segs.len().saturating_sub(1)]
        .iter()
        .any(|s| matches!(*s, "tests" | "test" | "__tests__" | "spec"));

    let has_explicit_test_filename = (file_name.starts_with("test_") && file_name.ends_with(".py"))
        || file_name.ends_with("_test.py")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.go")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
        || file_name.ends_with("tests.cs")
        || file_name.ends_with("test.cs")
        || file_name.ends_with("tests.java")
        || file_name.ends_with("test.java");

    if file_name == "conftest.py" {
        return TestFileRole::SharedFixtureOrHelper;
    }

    if in_test_dir {
        let in_helper_subdir = segs[..segs.len().saturating_sub(1)].iter().any(|s| {
            matches!(
                *s,
                "fixtures"
                    | "helpers"
                    | "mocks"
                    | "fakes"
                    | "stubs"
                    | "__mocks__"
                    | "common"
                    | "support"
                    | "factories"
            )
        });
        if in_helper_subdir && !has_explicit_test_filename {
            return TestFileRole::SharedFixtureOrHelper;
        }
        if !has_explicit_test_filename {
            if file_name.ends_with(".py") {
                return TestFileRole::SharedFixtureOrHelper;
            }
            if file_name == "mod.rs"
                || file_name == "common.rs"
                || file_name == "utils.rs"
                || file_name == "util.rs"
                || file_name.starts_with("common.")
                || file_name.starts_with("helper")
                || file_name.starts_with("fixture")
                || file_name.starts_with("mock")
                || file_name.contains("_helper.")
                || file_name.contains("_helpers.")
                || file_name.contains("_fixture.")
                || file_name.contains("_fixtures.")
            {
                return TestFileRole::SharedFixtureOrHelper;
            }
        }
        return TestFileRole::TestSuite;
    }

    if has_explicit_test_filename {
        return TestFileRole::TestSuite;
    }

    TestFileRole::Production
}

pub fn is_test_suite_path(rel_path: &str) -> bool {
    matches!(classify_test_role(rel_path), TestFileRole::TestSuite)
}

/// Resolve workspace-relative paths on disk using direct $O(1)$ file stat probes
/// (never walking the workspace) and normalize test-to-target hints cleanly without
/// brittle hardcoded project folder names.
pub fn enrich_paths_with_root(
    root: &Path,
    rel: &str,
    lang: &str,
    rels: &mut Vec<Relationship>,
    _symbols: &[Symbol],
) {
    let parent = Path::new(rel).parent().unwrap_or(Path::new(""));
    let mut extra_rels: Vec<Relationship> = Vec::new();

    for r in rels.iter_mut() {
        match (lang, r.kind.as_str()) {
            ("typescript" | "javascript", "IMPORTS" | "IMPORTS_SYMBOL") => {
                let (file_part, sym_suffix) = if r.kind == "IMPORTS_SYMBOL" {
                    if let Some((f, s)) = r.target.split_once("::") {
                        (f.to_string(), Some(s.to_string()))
                    } else {
                        (r.target.clone(), None)
                    }
                } else {
                    (r.target.clone(), None)
                };

                if !r.is_external {
                    if let Some(resolved) = probe_ts_path_on_disk(root, rel, &file_part) {
                        r.target = if let Some(sym) = sym_suffix {
                            format!("{resolved}::{sym}")
                        } else {
                            resolved
                        };
                        r.is_external = false;
                    }
                }
            }
            ("python", "IMPORTS") => {
                if let Some(resolved) = probe_python_module_on_disk(root, rel, &r.target) {
                    r.target = resolved;
                    r.is_external = false;
                }
            }
            ("python", "IMPORTS_SYMBOL") => {
                if let Some((mod_part, sym)) = r.target.split_once("::") {
                    let resolved_mod = probe_python_module_on_disk(root, rel, mod_part);
                    let sub_spec = if mod_part.chars().all(|c| c == '.') {
                        format!("{mod_part}{sym}")
                    } else {
                        format!("{mod_part}.{sym}")
                    };
                    if let Some(sub_res) = probe_exact_python_module_on_disk(root, rel, &sub_spec) {
                        extra_rels.push(Relationship {
                            source: rel.into(),
                            target: sub_res,
                            kind: "IMPORTS".into(),
                            evidence: "PYTHON_RELATIVE_SUBMODULE_IMPORT".into(),
                            confidence: 0.99,
                            line: r.line,
                            is_external: false,
                        });
                    }
                    if let Some(resolved) = resolved_mod {
                        r.target = format!("{resolved}::{sym}");
                        r.is_external = false;
                    }
                }
            }
            ("rust", "IMPORTS") if r.evidence == "RUST_MOD_DECLARATION" => {
                if let Some(mod_name) = r.target.strip_prefix("mod::") {
                    if let Some(resolved) = probe_rust_mod_on_disk(root, rel, mod_name) {
                        r.target = resolved;
                        r.is_external = false;
                    }
                }
            }
            ("rust", "IMPORTS" | "IMPORTS_SYMBOL") if !r.is_external => {
                let raw = r.target.as_str();
                if raw.starts_with("crate::")
                    || raw.starts_with("super::")
                    || raw.starts_with("self::")
                {
                    if let Some(resolved_file) = probe_rust_use_path_on_disk(root, rel, raw) {
                        if r.kind == "IMPORTS" {
                            extra_rels.push(Relationship {
                                source: rel.into(),
                                target: resolved_file,
                                kind: "IMPORTS".into(),
                                evidence: "RUST_USE_MODULE_FILE".into(),
                                confidence: 0.95,
                                line: r.line,
                                is_external: false,
                            });
                        } else if let Some(sym) = raw.rsplit("::").next() {
                            if sym != "*" {
                                r.target = format!("{resolved_file}::{sym}");
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    rels.extend(extra_rels);

    // Language-specific test suite to production target naming conventions
    // (only for verified TestSuite files; never clone IMPORTS into TESTS).
    let file_name = Path::new(rel)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut test_targets: Vec<(String, &'static str, f64)> = Vec::new();
    let is_suite = is_test_suite_path(rel);

    if is_suite && (lang == "typescript" || lang == "javascript") {
        for suffix in [
            ".spec.ts",
            ".test.ts",
            ".spec.tsx",
            ".test.tsx",
            ".spec.js",
            ".test.js",
        ] {
            if let Some(prefix) = rel.strip_suffix(suffix) {
                let ext = if suffix.ends_with(".tsx") {
                    ".tsx"
                } else if suffix.ends_with(".js") {
                    ".js"
                } else {
                    ".ts"
                };
                let direct = format!("{prefix}{ext}");
                if root.join(&direct).is_file() {
                    test_targets.push((direct, "NAMING_CONVENTION", 0.95));
                } else if let Some(src_cand) =
                    direct.strip_prefix("tests/").map(|s| format!("src/{s}"))
                {
                    if root.join(&src_cand).is_file() {
                        test_targets.push((src_cand, "NAMING_CONVENTION", 0.92));
                    } else {
                        test_targets.push((direct, "NAMING_CONVENTION", 0.85));
                    }
                } else {
                    test_targets.push((direct, "NAMING_CONVENTION", 0.90));
                }
                break;
            }
        }
    } else if is_suite && lang == "rust" && rel.starts_with("tests/") && rel.ends_with(".rs") {
        let stem = rel
            .trim_start_matches("tests/")
            .trim_end_matches(".rs")
            .trim_end_matches("_test");
        let cand_file = format!("src/{stem}.rs");
        let cand_mod = format!("src/{stem}/mod.rs");
        if root.join(&cand_mod).is_file() && !root.join(&cand_file).is_file() {
            test_targets.push((cand_mod, "NAMING_CONVENTION", 0.95));
        } else if root.join(&cand_file).is_file() {
            test_targets.push((cand_file, "NAMING_CONVENTION", 0.95));
        } else {
            test_targets.push((format!("{stem}.rs"), "RUST_TEST_STEM", 0.75));
        }
    } else if is_suite && lang == "python" && rel.ends_with(".py") {
        let stem = file_name
            .trim_end_matches(".py")
            .trim_start_matches("test_")
            .trim_end_matches("_test");
        if !stem.is_empty() {
            let candidates = [
                normalize_rel_path(&parent.join(format!("{stem}.py"))),
                format!("src/{stem}.py"),
                format!("app/{stem}.py"),
            ];
            if let Some(hit) = candidates.into_iter().find(|c| root.join(c).is_file()) {
                test_targets.push((hit, "NAMING_CONVENTION", 0.95));
            } else {
                test_targets.push((format!("{stem}.py"), "PYTHON_TEST_STEM", 0.75));
            }
        }
    } else if is_suite
        && lang == "csharp"
        && (rel.ends_with("Tests.cs") || rel.ends_with("Test.cs"))
    {
        let stem = file_name
            .trim_end_matches("Tests.cs")
            .trim_end_matches("Test.cs");
        if !stem.is_empty() {
            let candidates = [
                normalize_rel_path(&parent.join(format!("{stem}.cs"))),
                format!("src/{stem}.cs"),
            ];
            if let Some(hit) = candidates.into_iter().find(|c| root.join(c).is_file()) {
                test_targets.push((hit, "NAMING_CONVENTION", 0.95));
            } else {
                test_targets.push((format!("{stem}.cs"), "CSHARP_TEST_STEM", 0.75));
            }
        }
    }

    for (target, evidence, confidence) in test_targets {
        rels.push(Relationship {
            source: rel.into(),
            target,
            kind: "TESTS".into(),
            evidence: evidence.into(),
            confidence,
            line: 1,
            is_external: false,
        });
    }
}

fn probe_ts_path_on_disk(root: &Path, current_file: &str, raw_candidate: &str) -> Option<String> {
    if !raw_candidate.contains('/') && !raw_candidate.starts_with('.') {
        return None;
    }
    let norm = if raw_candidate.starts_with('.') {
        let p = Path::new(current_file).parent().unwrap_or(Path::new(""));
        normalize_rel_path(&p.join(raw_candidate))
    } else {
        raw_candidate.replace('\\', "/")
    };

    if root.join(&norm).is_file() {
        return Some(norm);
    }
    let stem = norm
        .strip_suffix(".ts")
        .or_else(|| norm.strip_suffix(".js"))
        .or_else(|| norm.strip_suffix(".tsx"))
        .or_else(|| norm.strip_suffix(".jsx"))
        .unwrap_or(&norm);

    for ext in ["ts", "tsx", "d.ts", "js", "jsx", "mjs", "cjs"] {
        let cand = format!("{stem}.{ext}");
        if root.join(&cand).is_file() {
            return Some(cand);
        }
    }
    for idx in ["index.ts", "index.tsx", "index.js", "index.jsx"] {
        let cand = format!("{stem}/{idx}");
        if root.join(&cand).is_file() {
            return Some(cand);
        }
    }
    None
}

fn probe_python_module_on_disk(root: &Path, current_file: &str, mod_spec: &str) -> Option<String> {
    let clean = mod_spec.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.starts_with('.') {
        let dots = clean.chars().take_while(|c| *c == '.').count();
        let rest = &clean[dots..];
        let mut dir = Path::new(current_file)
            .parent()
            .unwrap_or(Path::new(""))
            .to_path_buf();
        for _ in 1..dots {
            if !dir.pop() {
                break;
            }
        }
        let rel_base = if rest.is_empty() {
            normalize_rel_path(&dir)
        } else {
            let sub = rest.replace('.', "/");
            if dir.as_os_str().is_empty() {
                sub
            } else {
                normalize_rel_path(&dir.join(sub))
            }
        };
        if !rel_base.is_empty() {
            let file_cand = format!("{rel_base}.py");
            if root.join(&file_cand).is_file() {
                return Some(file_cand);
            }
            let init_cand = format!("{rel_base}/__init__.py");
            if root.join(&init_cand).is_file() {
                return Some(init_cand);
            }
        } else if root.join("__init__.py").is_file() {
            return Some("__init__.py".to_string());
        }
        return None;
    }

    let mod_slash = clean.replace('.', "/");
    let parts: Vec<&str> = clean.split('.').collect();
    for prefix in ["", "src/", "app/"] {
        let file_cand = format!("{prefix}{mod_slash}.py");
        if root.join(&file_cand).is_file() {
            return Some(file_cand);
        }
        let init_cand = format!("{prefix}{mod_slash}/__init__.py");
        if root.join(&init_cand).is_file() {
            return Some(init_cand);
        }
        // `from pkg.mod import Item` or `from pkg.sub.mod import func` -> drop last segment if file
        if parts.len() >= 2 {
            let parent_slash = parts[..parts.len() - 1].join("/");
            let parent_cand = format!("{prefix}{parent_slash}.py");
            if root.join(&parent_cand).is_file() {
                return Some(parent_cand);
            }
        }
    }
    None
}

fn probe_rust_mod_on_disk(root: &Path, current_file: &str, mod_name: &str) -> Option<String> {
    let parent = Path::new(current_file).parent().unwrap_or(Path::new(""));
    let file_name = Path::new(current_file)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let stem = Path::new(current_file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut candidates = Vec::new();
    if file_name == "lib.rs" || file_name == "main.rs" || file_name == "mod.rs" {
        candidates.push(normalize_rel_path(&parent.join(format!("{mod_name}.rs"))));
        candidates.push(normalize_rel_path(&parent.join(mod_name).join("mod.rs")));
    } else if !stem.is_empty() {
        candidates.push(normalize_rel_path(
            &parent.join(stem).join(format!("{mod_name}.rs")),
        ));
        candidates.push(normalize_rel_path(
            &parent.join(stem).join(mod_name).join("mod.rs"),
        ));
        candidates.push(normalize_rel_path(&parent.join(format!("{mod_name}.rs"))));
    }
    candidates.into_iter().find(|c| root.join(c).is_file())
}

fn probe_rust_use_path_on_disk(root: &Path, current_file: &str, use_path: &str) -> Option<String> {
    let segs: Vec<&str> = use_path.split("::").collect();
    if segs.len() < 2 {
        return None;
    }
    let (base_dir, mod_segs): (String, &[&str]) = if segs[0] == "crate" {
        // Infer crate root dir from current_file (either src/ or projects/foo/src/)
        let norm = current_file.replace('\\', "/");
        if let Some(idx) = norm.find("/src/") {
            (format!("{}/src", &norm[..idx]), &segs[1..])
        } else if norm.starts_with("src/") {
            ("src".to_string(), &segs[1..])
        } else {
            ("src".to_string(), &segs[1..])
        }
    } else if segs[0] == "self" {
        let p = Path::new(current_file).parent().unwrap_or(Path::new(""));
        (normalize_rel_path(p), &segs[1..])
    } else if segs[0] == "super" {
        let mut p = Path::new(current_file)
            .parent()
            .unwrap_or(Path::new(""))
            .to_path_buf();
        p.pop();
        (normalize_rel_path(&p), &segs[1..])
    } else {
        return None;
    };

    // Try progressively shorter prefixes to match `<dir>/<seg1>/<seg2>.rs` or `<dir>/<seg1>/mod.rs`
    for len in (1..=mod_segs.len()).rev() {
        let sub = mod_segs[..len]
            .iter()
            .filter(|s| **s != "*")
            .copied()
            .collect::<Vec<_>>()
            .join("/");
        if sub.is_empty() {
            continue;
        }
        let direct = if base_dir.is_empty() {
            format!("{sub}.rs")
        } else {
            format!("{base_dir}/{sub}.rs")
        };
        if root.join(&direct).is_file() {
            return Some(direct);
        }
        let mod_rs = if base_dir.is_empty() {
            format!("{sub}/mod.rs")
        } else {
            format!("{base_dir}/{sub}/mod.rs")
        };
        if root.join(&mod_rs).is_file() {
            return Some(mod_rs);
        }
    }
    None
}

fn probe_exact_python_module_on_disk(
    root: &Path,
    current_file: &str,
    mod_spec: &str,
) -> Option<String> {
    let clean = mod_spec.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.starts_with('.') {
        let dots = clean.chars().take_while(|c| *c == '.').count();
        let rest = &clean[dots..];
        let mut dir = Path::new(current_file)
            .parent()
            .unwrap_or(Path::new(""))
            .to_path_buf();
        for _ in 1..dots {
            if !dir.pop() {
                break;
            }
        }
        let rel_base = if rest.is_empty() {
            normalize_rel_path(&dir)
        } else {
            let sub = rest.replace('.', "/");
            if dir.as_os_str().is_empty() {
                sub
            } else {
                normalize_rel_path(&dir.join(sub))
            }
        };
        if !rel_base.is_empty() {
            let file_cand = format!("{rel_base}.py");
            if root.join(&file_cand).is_file() {
                return Some(file_cand);
            }
            let init_cand = format!("{rel_base}/__init__.py");
            if root.join(&init_cand).is_file() {
                return Some(init_cand);
            }
        } else if root.join("__init__.py").is_file() {
            return Some("__init__.py".to_string());
        }
        return None;
    }

    let mod_slash = clean.replace('.', "/");
    for prefix in ["", "src/", "app/"] {
        let file_cand = format!("{prefix}{mod_slash}.py");
        if root.join(&file_cand).is_file() {
            return Some(file_cand);
        }
        let init_cand = format!("{prefix}{mod_slash}/__init__.py");
        if root.join(&init_cand).is_file() {
            return Some(init_cand);
        }
    }
    None
}

#[derive(Clone, Debug)]
enum PyScopeBinding {
    Alias(PythonAliasRecord),
    DottedRoot(Vec<(String, Option<String>, bool)>),
    LocalDef,
    LocalConst,
    LocalVar,
}

pub(crate) fn is_upper_snake_case_const(name: &str) -> bool {
    if name.is_empty() || name == "_" || (name.starts_with("__") && name.ends_with("__")) {
        return false;
    }
    let has_upper = name.bytes().any(|b| b.is_ascii_uppercase());
    let valid_chars = name
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    let starts_valid = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_uppercase() || b == b'_');
    has_upper && valid_chars && starts_valid
}

fn is_valid_py_constant_name(name: &str, has_type_annotation: bool) -> bool {
    if name.is_empty()
        || name == "_"
        || (name.starts_with("__") && name.ends_with("__"))
        || matches!(name, "True" | "False" | "None")
    {
        return false;
    }
    if is_upper_snake_case_const(name) {
        return true;
    }
    if has_type_annotation {
        return name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
    }
    false
}

fn is_pascal_case_ident(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.bytes().any(|b| b.is_ascii_lowercase())
}

fn is_py_const_ident_or_expr(node: Node, src: &[u8], depth: usize) -> bool {
    match node.kind() {
        "identifier" => is_upper_snake_case_const(&node_text(node, src)),
        _ => is_py_constant_expr(node, src, depth + 1),
    }
}

fn is_snake_or_lower_ident(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_py_const_constructor_call(node: Node, src: &[u8], depth: usize) -> bool {
    let Some(func) = node.child_by_field_name("function") else {
        return false;
    };
    let callee_ok = match func.kind() {
        "identifier" => {
            let nm = node_text(func, src);
            is_pascal_case_ident(&nm) || is_snake_or_lower_ident(&nm)
        }
        "attribute" => func.child_by_field_name("attribute").is_some_and(|a| {
            let nm = node_text(a, src);
            is_pascal_case_ident(&nm) || is_snake_or_lower_ident(&nm)
        }),
        _ => false,
    };
    if !callee_ok {
        return false;
    }
    let Some(args) = node.child_by_field_name("arguments") else {
        return false;
    };
    let mut w = args.walk();
    args.named_children(&mut w)
        .filter(|c| c.kind() != "comment")
        .all(|ch| match ch.kind() {
            "keyword_argument" => ch
                .child_by_field_name("value")
                .is_some_and(|v| is_py_const_ident_or_expr(v, src, depth + 1)),
            _ => is_py_const_ident_or_expr(ch, src, depth + 1),
        })
}

fn expr_contains_call_or_class_dict(node: Node) -> bool {
    if matches!(node.kind(), "call" | "dictionary") {
        return true;
    }
    let mut w = node.walk();
    node.named_children(&mut w)
        .any(expr_contains_call_or_class_dict)
}

fn is_py_constant_expr(node: Node, src: &[u8], depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    match node.kind() {
        "integer"
        | "float"
        | "string"
        | "concatenated_string"
        | "true"
        | "false"
        | "none"
        | "ellipsis" => true,
        "parenthesized_expression" => node
            .named_child(0)
            .is_some_and(|inner| is_py_constant_expr(inner, src, depth + 1)),
        "unary_operator" | "not_operator" => node
            .child_by_field_name("argument")
            .is_some_and(|arg| is_py_constant_expr(arg, src, depth + 1)),
        "binary_operator" | "boolean_operator" | "comparison_operator" => {
            let mut w = node.walk();
            let children: Vec<Node> = node
                .named_children(&mut w)
                .filter(|c| c.kind() != "comment")
                .collect();
            !children.is_empty()
                && children
                    .into_iter()
                    .all(|ch| is_py_const_ident_or_expr(ch, src, depth))
        }
        "list" | "tuple" | "set" => {
            let mut w = node.walk();
            node.named_children(&mut w)
                .filter(|c| c.kind() != "comment")
                .all(|ch| is_py_const_ident_or_expr(ch, src, depth))
        }
        "dictionary" => {
            let mut w = node.walk();
            node.named_children(&mut w)
                .filter(|c| c.kind() != "comment")
                .all(|ch| {
                    ch.kind() == "pair"
                        && ch
                            .child_by_field_name("key")
                            .is_some_and(|k| is_py_constant_expr(k, src, depth + 1))
                        && ch
                            .child_by_field_name("value")
                            .is_some_and(|v| match v.kind() {
                                "identifier" => {
                                    let txt = node_text(v, src);
                                    is_upper_snake_case_const(&txt) || is_pascal_case_ident(&txt)
                                }
                                _ => is_py_constant_expr(v, src, depth + 1),
                            })
                })
        }
        "call" => is_py_const_constructor_call(node, src, depth),
        _ => false,
    }
}

fn collect_py_constant_targets_in_stmt(
    stmt: Node,
    src: &[u8],
) -> Vec<(String, usize, usize, String)> {
    let mut assign = match stmt.kind() {
        "assignment" => stmt,
        "expression_statement" => match stmt.named_child(0) {
            Some(ch) if ch.kind() == "assignment" => ch,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };

    let mut lhs_nodes: Vec<(Node, bool)> = Vec::new();
    let mut depth = 0;
    loop {
        if depth > 8 {
            return Vec::new();
        }
        let Some(left) = assign.child_by_field_name("left") else {
            return Vec::new();
        };
        let has_type = assign.child_by_field_name("type").is_some();
        lhs_nodes.push((left, has_type));
        let Some(right) = assign.child_by_field_name("right") else {
            return Vec::new();
        };
        if right.kind() == "assignment" {
            assign = right;
            depth += 1;
        } else {
            let terminal_ok =
                if right.kind() == "expression_list" || matches!(right.kind(), "tuple" | "list") {
                    let mut rw = right.walk();
                    let items: Vec<Node> = right
                        .named_children(&mut rw)
                        .filter(|c| c.kind() != "comment")
                        .collect();
                    !items.is_empty() && items.into_iter().all(|it| is_py_constant_expr(it, src, 0))
                } else {
                    is_py_constant_expr(right, src, 0)
                };
            if !terminal_ok {
                return Vec::new();
            }
            let strict_upper = expr_contains_call_or_class_dict(right);
            let sig = normalize_signature(&node_text(stmt, src));
            let line = stmt.start_position().row + 1;
            let end_line = stmt.end_position().row + 1;
            let mut names = Vec::new();
            for (left_node, left_has_type) in lhs_nodes {
                collect_lhs_ident_names(left_node, left_has_type && !strict_upper, src, &mut names);
            }
            return names
                .into_iter()
                .map(|nm| (nm, line, end_line, sig.clone()))
                .collect();
        }
    }
}

fn collect_lhs_ident_names(node: Node, has_type: bool, src: &[u8], out: &mut Vec<String>) {
    match node.kind() {
        "identifier" => {
            let nm = node_text(node, src);
            if is_valid_py_constant_name(&nm, has_type) {
                out.push(nm);
            }
        }
        "tuple_pattern" | "list_pattern" | "pattern_list" | "parenthesized_expression" => {
            let mut w = node.walk();
            for ch in node.named_children(&mut w) {
                collect_lhs_ident_names(ch, has_type, src, out);
            }
        }
        _ => {}
    }
}

pub fn extract_python_module_constants(
    root_node: Node,
    src: &[u8],
    path: &str,
    out_symbols: &mut Vec<Symbol>,
) {
    let mut seen_names: HashSet<String> = out_symbols.iter().map(|s| s.name.clone()).collect();
    let mut w = root_node.walk();
    for ch in root_node.named_children(&mut w) {
        if ch.kind() != "expression_statement" {
            continue;
        }
        for (name, line, end_line, sig) in collect_py_constant_targets_in_stmt(ch, src) {
            if !seen_names.insert(name.clone()) {
                continue;
            }
            let fp = hash(sig.as_bytes());
            let stable = hash(format!("{path}\0CONSTANT\0{name}\0{fp}").as_bytes());
            out_symbols.push(Symbol {
                id: format!("ent_{}", &stable[..24]),
                path: path.into(),
                name,
                kind: "CONSTANT".into(),
                line,
                end_line,
                signature: sig,
                fingerprint: fp,
            });
        }
    }
}

fn lookup_py_binding<'a>(
    scopes: &'a [HashMap<String, PyScopeBinding>],
    name: &str,
) -> Option<&'a PyScopeBinding> {
    scopes.iter().rev().find_map(|s| s.get(name))
}

fn extract_py_dotted_chain(node: Node, src: &[u8]) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" => {
            let t = node_text(node, src);
            if t.is_empty() { None } else { Some(vec![t]) }
        }
        "attribute" => {
            let obj = node.child_by_field_name("object")?;
            let attr = node.child_by_field_name("attribute")?;
            let mut chain = extract_py_dotted_chain(obj, src)?;
            let attr_txt = node_text(attr, src);
            if attr_txt.is_empty() {
                return None;
            }
            chain.push(attr_txt);
            Some(chain)
        }
        _ => None,
    }
}

fn bind_py_pattern_vars(node: Node, src: &[u8], scope: &mut HashMap<String, PyScopeBinding>) {
    match node.kind() {
        "identifier" => {
            let name = node_text(node, src);
            if !name.is_empty() && name != "_" {
                scope.insert(name, PyScopeBinding::LocalVar);
            }
        }
        "tuple_pattern"
        | "list_pattern"
        | "pattern_list"
        | "parenthesized_expression"
        | "list_splat_pattern"
        | "dictionary_splat_pattern"
        | "default_parameter"
        | "typed_parameter"
        | "typed_default_parameter" => {
            if matches!(
                node.kind(),
                "default_parameter" | "typed_parameter" | "typed_default_parameter"
            ) {
                let mut w = node.walk();
                for ch in node.named_children(&mut w) {
                    if matches!(ch.kind(), "identifier" | "tuple_pattern" | "list_pattern") {
                        bind_py_pattern_vars(ch, src, scope);
                        break;
                    }
                }
                if let Some(name_ch) = node.child_by_field_name("name") {
                    bind_py_pattern_vars(name_ch, src, scope);
                }
                return;
            }
            let mut w = node.walk();
            for ch in node.named_children(&mut w) {
                bind_py_pattern_vars(ch, src, scope);
            }
        }
        "as_pattern_target" => {
            let mut w = node.walk();
            for ch in node.named_children(&mut w) {
                bind_py_pattern_vars(ch, src, scope);
            }
        }
        "attribute" | "subscript" => {}
        _ => {}
    }
}

fn resolve_py_import_target(
    root: &Path,
    rel_path: &str,
    mod_spec: &str,
    sym_opt: Option<&str>,
) -> (Option<String>, Option<String>, bool) {
    if let Some(sym) = sym_opt {
        let sub_spec = if mod_spec.chars().all(|c| c == '.') {
            format!("{mod_spec}{sym}")
        } else {
            format!("{mod_spec}.{sym}")
        };
        if let Some(sub_file) = probe_exact_python_module_on_disk(root, rel_path, &sub_spec) {
            return (Some(sub_file), None, false);
        }
    }
    if let Some(file_hit) = probe_python_module_on_disk(root, rel_path, mod_spec) {
        return (Some(file_hit), sym_opt.map(|s| s.to_string()), false);
    }
    let is_ext = !mod_spec.starts_with('.') && is_known_external_package(mod_spec, "python");
    (None, sym_opt.map(|s| s.to_string()), is_ext)
}

fn bind_py_import_node(
    root: &Path,
    rel_path: &str,
    n: Node,
    src: &[u8],
    is_module_level: bool,
    scopes: &mut [HashMap<String, PyScopeBinding>],
    aliases_out: &mut Vec<PythonAliasRecord>,
) {
    let line = n.start_position().row + 1;
    match n.kind() {
        "import_statement" => {
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                if ch.kind() == "aliased_import" {
                    let mod_name = ch
                        .child_by_field_name("name")
                        .map(|m| node_text(m, src))
                        .unwrap_or_default();
                    let alias_name = ch
                        .child_by_field_name("alias")
                        .map(|a| node_text(a, src))
                        .unwrap_or_default();
                    if !mod_name.is_empty() && !alias_name.is_empty() {
                        let (disk_file, _, is_ext) =
                            resolve_py_import_target(root, rel_path, &mod_name, None);
                        let rec = PythonAliasRecord {
                            local_name: alias_name.clone(),
                            target_module: disk_file.unwrap_or_else(|| mod_name.clone()),
                            target_symbol: None,
                            is_external: is_ext,
                            is_module_level,
                            line,
                        };
                        if let Some(cur) = scopes.last_mut() {
                            cur.insert(alias_name, PyScopeBinding::Alias(rec.clone()));
                        }
                        aliases_out.push(rec);
                    }
                } else if ch.kind() == "dotted_name" {
                    let mod_name = node_text(ch, src);
                    if !mod_name.is_empty() {
                        let (disk_file, _, is_ext) =
                            resolve_py_import_target(root, rel_path, &mod_name, None);
                        let resolved_mod = disk_file.clone().unwrap_or_else(|| mod_name.clone());
                        if let Some(first_seg) = mod_name.split('.').next() {
                            if mod_name.contains('.') {
                                let rec = PythonAliasRecord {
                                    local_name: mod_name.clone(),
                                    target_module: resolved_mod.clone(),
                                    target_symbol: None,
                                    is_external: is_ext,
                                    is_module_level,
                                    line,
                                };
                                aliases_out.push(rec);
                                if let Some(cur) = scopes.last_mut() {
                                    match cur.get_mut(first_seg) {
                                        Some(PyScopeBinding::DottedRoot(list)) => {
                                            list.push((mod_name, disk_file, is_ext));
                                        }
                                        _ => {
                                            cur.insert(
                                                first_seg.to_string(),
                                                PyScopeBinding::DottedRoot(vec![(
                                                    mod_name, disk_file, is_ext,
                                                )]),
                                            );
                                        }
                                    }
                                }
                            } else {
                                let rec = PythonAliasRecord {
                                    local_name: mod_name.clone(),
                                    target_module: resolved_mod,
                                    target_symbol: None,
                                    is_external: is_ext,
                                    is_module_level,
                                    line,
                                };
                                if let Some(cur) = scopes.last_mut() {
                                    cur.insert(mod_name, PyScopeBinding::Alias(rec.clone()));
                                }
                                aliases_out.push(rec);
                            }
                        }
                    }
                }
            }
        }
        "import_from_statement" => {
            let mod_spec = n
                .child_by_field_name("module_name")
                .map(|m| node_text(m, src).trim().to_string())
                .unwrap_or_default();
            if mod_spec.is_empty() {
                return;
            }
            let mut nc = n.walk();
            for name_node in n.children_by_field_name("name", &mut nc) {
                let name_line = name_node.start_position().row + 1;
                if name_node.kind() == "aliased_import" {
                    let orig_sym = name_node
                        .child_by_field_name("name")
                        .map(|x| node_text(x, src))
                        .unwrap_or_default();
                    let alias_sym = name_node
                        .child_by_field_name("alias")
                        .map(|x| node_text(x, src))
                        .unwrap_or_default();
                    let orig_clean = orig_sym.trim();
                    let alias_clean = alias_sym.trim();
                    if !orig_clean.is_empty() && !alias_clean.is_empty() && orig_clean != "*" {
                        let (disk_file, sym_opt, is_ext) =
                            resolve_py_import_target(root, rel_path, &mod_spec, Some(orig_clean));
                        let rec = PythonAliasRecord {
                            local_name: alias_clean.to_string(),
                            target_module: disk_file.unwrap_or_else(|| mod_spec.clone()),
                            target_symbol: sym_opt,
                            is_external: is_ext,
                            is_module_level,
                            line: name_line,
                        };
                        if let Some(cur) = scopes.last_mut() {
                            cur.insert(alias_clean.to_string(), PyScopeBinding::Alias(rec.clone()));
                        }
                        aliases_out.push(rec);
                    }
                } else {
                    let sym = node_text(name_node, src);
                    let sym_clean = sym.trim();
                    if !sym_clean.is_empty() && sym_clean != "*" {
                        let (disk_file, sym_opt, is_ext) =
                            resolve_py_import_target(root, rel_path, &mod_spec, Some(sym_clean));
                        let rec = PythonAliasRecord {
                            local_name: sym_clean.to_string(),
                            target_module: disk_file.unwrap_or_else(|| mod_spec.clone()),
                            target_symbol: sym_opt,
                            is_external: is_ext,
                            is_module_level,
                            line: name_line,
                        };
                        if let Some(cur) = scopes.last_mut() {
                            cur.insert(sym_clean.to_string(), PyScopeBinding::Alias(rec.clone()));
                        }
                        aliases_out.push(rec);
                    }
                }
            }
        }
        _ => {}
    }
}

fn record_py_call(
    root: &Path,
    rel_path: &str,
    n: Node,
    src: &[u8],
    scopes: &[HashMap<String, PyScopeBinding>],
    calls_out: &mut Vec<PythonCallSite>,
) {
    if crate::analyzer::is_inside_decorator_pub(n) {
        return;
    }
    let Some(func) = n.child_by_field_name("function") else {
        return;
    };
    let line = n.start_position().row + 1;
    if func.kind() == "identifier" {
        let callee_name = node_text(func, src);
        if callee_name.is_empty() {
            return;
        }
        let mut site = PythonCallSite {
            line,
            callee_name: callee_name.clone(),
            receiver: None,
            is_locally_shadowed: false,
            local_def_same_file: false,
            resolved_target_module: None,
            resolved_target_file: None,
            resolved_target_symbol: None,
            resolved_is_external: false,
        };
        if let Some(binding) = lookup_py_binding(scopes, &callee_name) {
            match binding {
                PyScopeBinding::LocalDef => {
                    site.is_locally_shadowed = true;
                    site.local_def_same_file = true;
                }
                PyScopeBinding::LocalVar => {
                    site.is_locally_shadowed = true;
                }
                PyScopeBinding::Alias(rec) => {
                    site.resolved_target_module = Some(rec.target_module.clone());
                    site.resolved_is_external = rec.is_external;
                    if rec.target_module.ends_with(".py") {
                        site.resolved_target_file = Some(rec.target_module.clone());
                    } else if !rec.is_external {
                        if let Some(f) =
                            probe_python_module_on_disk(root, rel_path, &rec.target_module)
                        {
                            site.resolved_target_file = Some(f);
                        }
                    }
                    site.resolved_target_symbol = rec
                        .target_symbol
                        .clone()
                        .or_else(|| Some(callee_name.clone()));
                }
                PyScopeBinding::DottedRoot(_) | PyScopeBinding::LocalConst => {}
            }
        }
        calls_out.push(site);
    } else if func.kind() == "attribute" {
        let callee_name = func
            .child_by_field_name("attribute")
            .map(|a| node_text(a, src))
            .unwrap_or_default();
        if callee_name.is_empty() {
            return;
        }
        let chain_opt = func
            .child_by_field_name("object")
            .and_then(|obj| extract_py_dotted_chain(obj, src));
        let mut site = PythonCallSite {
            line,
            callee_name: callee_name.clone(),
            receiver: chain_opt.as_ref().map(|c| c.join(".")),
            is_locally_shadowed: false,
            local_def_same_file: false,
            resolved_target_module: None,
            resolved_target_file: None,
            resolved_target_symbol: None,
            resolved_is_external: false,
        };
        if let Some(chain) = chain_opt {
            let full_recv = chain.join(".");
            let root_ident = &chain[0];
            if root_ident != "self" && root_ident != "cls" {
                if chain.len() == 1 {
                    if let Some(binding) = lookup_py_binding(scopes, root_ident) {
                        match binding {
                            PyScopeBinding::LocalVar | PyScopeBinding::LocalConst => {
                                site.is_locally_shadowed = true;
                            }
                            PyScopeBinding::LocalDef => {
                                site.local_def_same_file = true;
                            }
                            PyScopeBinding::Alias(rec) => {
                                site.resolved_target_module = Some(rec.target_module.clone());
                                site.resolved_is_external = rec.is_external;
                                if rec.target_module.ends_with(".py") {
                                    site.resolved_target_file = Some(rec.target_module.clone());
                                } else if !rec.is_external {
                                    if let Some(f) = probe_python_module_on_disk(
                                        root,
                                        rel_path,
                                        &rec.target_module,
                                    ) {
                                        site.resolved_target_file = Some(f);
                                    }
                                }
                                if rec.target_symbol.is_some() {
                                    site.receiver = rec.target_symbol.clone();
                                }
                                site.resolved_target_symbol = Some(callee_name);
                            }
                            PyScopeBinding::DottedRoot(list) => {
                                if let Some((orig_mod, disk_opt, is_ext)) =
                                    list.iter().find(|(m, _, _)| m == &full_recv)
                                {
                                    site.resolved_target_module =
                                        Some(disk_opt.clone().unwrap_or_else(|| orig_mod.clone()));
                                    site.resolved_target_file = disk_opt.clone();
                                    site.resolved_target_symbol = Some(callee_name);
                                    site.resolved_is_external = *is_ext;
                                }
                            }
                        }
                    }
                } else if let Some(binding) = lookup_py_binding(scopes, root_ident) {
                    match binding {
                        PyScopeBinding::LocalVar | PyScopeBinding::LocalConst => {
                            site.is_locally_shadowed = true;
                        }
                        PyScopeBinding::DottedRoot(list) => {
                            if let Some((orig_mod, disk_opt, is_ext)) =
                                list.iter().find(|(m, _, _)| m == &full_recv)
                            {
                                site.resolved_target_module =
                                    Some(disk_opt.clone().unwrap_or_else(|| orig_mod.clone()));
                                site.resolved_target_file = disk_opt.clone();
                                site.resolved_target_symbol = Some(callee_name);
                                site.resolved_is_external = *is_ext;
                            }
                        }
                        PyScopeBinding::Alias(rec) if rec.target_symbol.is_none() => {
                            let rest_mod = chain[1..].join(".");
                            let mod_base = rec
                                .target_module
                                .trim_end_matches("/__init__.py")
                                .trim_end_matches(".py")
                                .replace('/', ".");
                            let combined = format!("{mod_base}.{rest_mod}");
                            let is_ext =
                                rec.is_external || is_known_external_package(&combined, "python");
                            let disk_opt = if is_ext {
                                None
                            } else {
                                probe_exact_python_module_on_disk(root, rel_path, &combined)
                            };
                            site.resolved_target_module =
                                Some(disk_opt.clone().unwrap_or(combined));
                            site.resolved_target_file = disk_opt;
                            site.resolved_target_symbol = Some(callee_name);
                            site.resolved_is_external = is_ext;
                        }
                        _ => {}
                    }
                }
            }
        }
        calls_out.push(site);
    }
}

fn prebind_py_module_defs(n: Node, src: &[u8], scope: &mut HashMap<String, PyScopeBinding>) {
    let mut w = n.walk();
    for ch in n.named_children(&mut w) {
        match ch.kind() {
            "function_definition" | "class_definition" => {
                if let Some(name_node) = ch.child_by_field_name("name") {
                    let nm = node_text(name_node, src);
                    if !nm.is_empty() {
                        scope.entry(nm).or_insert(PyScopeBinding::LocalDef);
                    }
                }
            }
            "decorated_definition" => {
                if let Some(def_node) = ch.child_by_field_name("definition") {
                    if let Some(name_node) = def_node.child_by_field_name("name") {
                        let nm = node_text(name_node, src);
                        if !nm.is_empty() {
                            scope.entry(nm).or_insert(PyScopeBinding::LocalDef);
                        }
                    }
                }
            }
            "expression_statement" => {
                for (const_name, _, _, _) in collect_py_constant_targets_in_stmt(ch, src) {
                    scope
                        .entry(const_name)
                        .or_insert(PyScopeBinding::LocalConst);
                }
            }
            _ => {}
        }
    }
}

fn record_py_ident_ref(
    _root: &Path,
    rel_path: &str,
    n: Node,
    src: &[u8],
    scopes: &[HashMap<String, PyScopeBinding>],
    refs_out: &mut Vec<PythonRefSite>,
) {
    let ref_name = node_text(n, src);
    if ref_name.is_empty()
        || matches!(
            ref_name.as_str(),
            "self" | "cls" | "True" | "False" | "None"
        )
    {
        return;
    }
    let line = n.start_position().row + 1;
    let Some(binding) = lookup_py_binding(scopes, &ref_name) else {
        return;
    };
    match binding {
        PyScopeBinding::Alias(rec) => {
            if rec.target_symbol.is_none() {
                return;
            }
            let sym_hint = rec.target_symbol.as_deref().unwrap_or(&ref_name);
            let is_workspace_py = !rec.is_external && rec.target_module.ends_with(".py");
            if !is_workspace_py
                && !is_upper_snake_case_const(&ref_name)
                && !is_upper_snake_case_const(sym_hint)
            {
                return;
            }
            let resolved_file = if is_workspace_py {
                Some(rec.target_module.clone())
            } else {
                None
            };
            refs_out.push(PythonRefSite {
                line,
                ref_name: ref_name.clone(),
                receiver: None,
                is_locally_shadowed: false,
                local_def_same_file: false,
                resolved_target_module: Some(rec.target_module.clone()),
                resolved_target_file: resolved_file,
                resolved_target_symbol: rec.target_symbol.clone().or(Some(ref_name)),
                resolved_is_external: rec.is_external,
            });
        }
        PyScopeBinding::LocalConst => {
            refs_out.push(PythonRefSite {
                line,
                ref_name,
                receiver: None,
                is_locally_shadowed: false,
                local_def_same_file: true,
                resolved_target_module: None,
                resolved_target_file: Some(rel_path.to_string()),
                resolved_target_symbol: None,
                resolved_is_external: false,
            });
        }
        PyScopeBinding::LocalVar | PyScopeBinding::LocalDef => {
            if is_upper_snake_case_const(&ref_name) {
                refs_out.push(PythonRefSite {
                    line,
                    ref_name,
                    receiver: None,
                    is_locally_shadowed: true,
                    local_def_same_file: matches!(binding, PyScopeBinding::LocalDef),
                    resolved_target_module: None,
                    resolved_target_file: None,
                    resolved_target_symbol: None,
                    resolved_is_external: false,
                });
            }
        }
        PyScopeBinding::DottedRoot(_) => {}
    }
}

fn record_py_attr_ref(
    root: &Path,
    rel_path: &str,
    n: Node,
    src: &[u8],
    scopes: &[HashMap<String, PyScopeBinding>],
    refs_out: &mut Vec<PythonRefSite>,
) -> bool {
    let attr_name = n
        .child_by_field_name("attribute")
        .map(|a| node_text(a, src))
        .unwrap_or_default();
    if attr_name.is_empty() {
        return false;
    }
    let Some(obj) = n.child_by_field_name("object") else {
        return false;
    };
    let Some(chain) = extract_py_dotted_chain(obj, src) else {
        return false;
    };
    let line = n.start_position().row + 1;
    let full_recv = chain.join(".");
    let root_ident = &chain[0];
    if root_ident == "self" || root_ident == "cls" {
        return true;
    }
    let Some(binding) = lookup_py_binding(scopes, root_ident) else {
        return true;
    };
    let mut site = PythonRefSite {
        line,
        ref_name: attr_name.clone(),
        receiver: Some(full_recv.clone()),
        is_locally_shadowed: false,
        local_def_same_file: false,
        resolved_target_module: None,
        resolved_target_file: None,
        resolved_target_symbol: None,
        resolved_is_external: false,
    };
    match binding {
        PyScopeBinding::LocalVar | PyScopeBinding::LocalConst => {
            if is_upper_snake_case_const(&attr_name) {
                site.is_locally_shadowed = true;
                refs_out.push(site);
            }
        }
        PyScopeBinding::LocalDef => {
            if is_upper_snake_case_const(&attr_name) {
                site.local_def_same_file = true;
                refs_out.push(site);
            }
        }
        PyScopeBinding::Alias(rec) => {
            if chain.len() == 1 {
                let disk_opt = if !rec.is_external && rec.target_module.ends_with(".py") {
                    Some(rec.target_module.clone())
                } else {
                    None
                };
                let keep = is_upper_snake_case_const(&attr_name)
                    || (disk_opt.is_some() && rec.target_symbol.is_none());
                if keep {
                    site.resolved_target_module = Some(rec.target_module.clone());
                    site.resolved_target_file = disk_opt;
                    site.resolved_target_symbol = Some(attr_name);
                    site.resolved_is_external = rec.is_external;
                    if rec.target_symbol.is_some() {
                        site.receiver = rec.target_symbol.clone();
                    }
                    refs_out.push(site);
                }
            } else if rec.target_symbol.is_none() && is_upper_snake_case_const(&attr_name) {
                let rest_mod = chain[1..].join(".");
                let mod_base = rec
                    .target_module
                    .trim_end_matches("/__init__.py")
                    .trim_end_matches(".py")
                    .replace('/', ".");
                let combined = format!("{mod_base}.{rest_mod}");
                let is_ext = rec.is_external || is_known_external_package(&combined, "python");
                let disk_opt = if is_ext {
                    None
                } else {
                    probe_exact_python_module_on_disk(root, rel_path, &combined)
                };
                site.resolved_target_module = Some(disk_opt.clone().unwrap_or(combined));
                site.resolved_target_file = disk_opt;
                site.resolved_target_symbol = Some(attr_name);
                site.resolved_is_external = is_ext;
                refs_out.push(site);
            }
        }
        PyScopeBinding::DottedRoot(list) => {
            if let Some((orig_mod, disk_opt, is_ext)) =
                list.iter().find(|(m, _, _)| m == &full_recv)
            {
                if !*is_ext || is_upper_snake_case_const(&attr_name) {
                    site.resolved_target_module =
                        Some(disk_opt.clone().unwrap_or_else(|| orig_mod.clone()));
                    site.resolved_target_file = disk_opt.clone();
                    site.resolved_target_symbol = Some(attr_name);
                    site.resolved_is_external = *is_ext;
                    refs_out.push(site);
                }
            }
        }
    }
    true
}

fn walk_py_node(
    root: &Path,
    rel_path: &str,
    n: Node,
    src: &[u8],
    scopes: &mut Vec<HashMap<String, PyScopeBinding>>,
    aliases_out: &mut Vec<PythonAliasRecord>,
    calls_out: &mut Vec<PythonCallSite>,
    refs_out: &mut Vec<PythonRefSite>,
) {
    match n.kind() {
        "module" => {
            prebind_py_module_defs(n, src, &mut scopes[0]);
            let mut w = n.walk();
            for ch in n.named_children(&mut w) {
                walk_py_node(
                    root,
                    rel_path,
                    ch,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
        }
        "import_statement" | "import_from_statement" => {
            let is_mod_lvl = scopes.len() == 1;
            bind_py_import_node(root, rel_path, n, src, is_mod_lvl, scopes, aliases_out);
        }
        "global_statement" | "nonlocal_statement" | "type" => {}
        "function_definition" => {
            if let Some(name_node) = n.child_by_field_name("name") {
                let nm = node_text(name_node, src);
                if !nm.is_empty() {
                    if let Some(cur) = scopes.last_mut() {
                        cur.insert(nm, PyScopeBinding::LocalDef);
                    }
                }
            }
            let mut fn_scope: HashMap<String, PyScopeBinding> = HashMap::new();
            if let Some(params) = n.child_by_field_name("parameters") {
                let mut pw = params.walk();
                for p in params.named_children(&mut pw) {
                    bind_py_pattern_vars(p, src, &mut fn_scope);
                }
                fn_scope.remove("self");
                fn_scope.remove("cls");
                let mut pw2 = params.walk();
                for p in params.named_children(&mut pw2) {
                    if matches!(p.kind(), "default_parameter" | "typed_default_parameter") {
                        if let Some(val) = p.child_by_field_name("value") {
                            walk_py_node(
                                root,
                                rel_path,
                                val,
                                src,
                                scopes,
                                aliases_out,
                                calls_out,
                                refs_out,
                            );
                        }
                    }
                }
            }
            scopes.push(fn_scope);
            if let Some(body) = n.child_by_field_name("body") {
                walk_py_node(
                    root,
                    rel_path,
                    body,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            scopes.pop();
        }
        "class_definition" => {
            if let Some(name_node) = n.child_by_field_name("name") {
                let nm = node_text(name_node, src);
                if !nm.is_empty() {
                    if let Some(cur) = scopes.last_mut() {
                        cur.insert(nm, PyScopeBinding::LocalDef);
                    }
                }
            }
            if let Some(supers) = n.child_by_field_name("superclasses") {
                walk_py_node(
                    root,
                    rel_path,
                    supers,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            scopes.push(HashMap::new());
            if let Some(body) = n.child_by_field_name("body") {
                walk_py_node(
                    root,
                    rel_path,
                    body,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            scopes.pop();
        }
        "lambda" => {
            let mut lam_scope: HashMap<String, PyScopeBinding> = HashMap::new();
            if let Some(params) = n.child_by_field_name("parameters") {
                let mut pw = params.walk();
                for p in params.named_children(&mut pw) {
                    bind_py_pattern_vars(p, src, &mut lam_scope);
                }
                lam_scope.remove("self");
                lam_scope.remove("cls");
            }
            scopes.push(lam_scope);
            if let Some(body) = n.child_by_field_name("body") {
                walk_py_node(
                    root,
                    rel_path,
                    body,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            scopes.pop();
        }
        "list_comprehension"
        | "set_comprehension"
        | "dictionary_comprehension"
        | "generator_expression" => {
            let mut comp_scope: HashMap<String, PyScopeBinding> = HashMap::new();
            let mut w = n.walk();
            for ch in n.named_children(&mut w) {
                if ch.kind() == "for_in_clause" {
                    if let Some(right) = ch.child_by_field_name("right") {
                        walk_py_node(
                            root,
                            rel_path,
                            right,
                            src,
                            scopes,
                            aliases_out,
                            calls_out,
                            refs_out,
                        );
                    }
                    if let Some(left) = ch.child_by_field_name("left") {
                        bind_py_pattern_vars(left, src, &mut comp_scope);
                    }
                }
            }
            scopes.push(comp_scope);
            let mut w2 = n.walk();
            for ch in n.named_children(&mut w2) {
                if ch.kind() != "for_in_clause" {
                    walk_py_node(
                        root,
                        rel_path,
                        ch,
                        src,
                        scopes,
                        aliases_out,
                        calls_out,
                        refs_out,
                    );
                }
            }
            scopes.pop();
        }
        "for_statement" => {
            if let Some(right) = n.child_by_field_name("right") {
                walk_py_node(
                    root,
                    rel_path,
                    right,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            if let Some(left) = n.child_by_field_name("left") {
                if let Some(cur) = scopes.last_mut() {
                    bind_py_pattern_vars(left, src, cur);
                }
            }
            if let Some(body) = n.child_by_field_name("body") {
                walk_py_node(
                    root,
                    rel_path,
                    body,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            if let Some(alt) = n.child_by_field_name("alternative") {
                walk_py_node(
                    root,
                    rel_path,
                    alt,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
        }
        "with_statement" => {
            let mut w = n.walk();
            for ch in n.named_children(&mut w) {
                if ch.kind() == "with_clause" {
                    let mut w2 = ch.walk();
                    for item in ch.named_children(&mut w2) {
                        if item.kind() == "with_item" {
                            if let Some(val) = item.child_by_field_name("value") {
                                if val.kind() == "as_pattern" {
                                    if let Some(expr) = val.named_child(0) {
                                        walk_py_node(
                                            root,
                                            rel_path,
                                            expr,
                                            src,
                                            scopes,
                                            aliases_out,
                                            calls_out,
                                            refs_out,
                                        );
                                    }
                                    if let Some(alias) = val.child_by_field_name("alias") {
                                        if let Some(cur) = scopes.last_mut() {
                                            bind_py_pattern_vars(alias, src, cur);
                                        }
                                    }
                                } else {
                                    walk_py_node(
                                        root,
                                        rel_path,
                                        val,
                                        src,
                                        scopes,
                                        aliases_out,
                                        calls_out,
                                        refs_out,
                                    );
                                }
                            }
                        }
                    }
                } else if ch.kind() == "block" {
                    walk_py_node(
                        root,
                        rel_path,
                        ch,
                        src,
                        scopes,
                        aliases_out,
                        calls_out,
                        refs_out,
                    );
                }
            }
        }
        "except_clause" => {
            let mut w = n.walk();
            for ch in n.named_children(&mut w) {
                if ch.kind() == "as_pattern" {
                    if let Some(alias) = ch.child_by_field_name("alias") {
                        if let Some(cur) = scopes.last_mut() {
                            bind_py_pattern_vars(alias, src, cur);
                        }
                    }
                } else if ch.kind() == "block" {
                    walk_py_node(
                        root,
                        rel_path,
                        ch,
                        src,
                        scopes,
                        aliases_out,
                        calls_out,
                        refs_out,
                    );
                }
            }
        }
        "assignment" => {
            if let Some(right) = n.child_by_field_name("right") {
                walk_py_node(
                    root,
                    rel_path,
                    right,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            if let Some(left) = n.child_by_field_name("left") {
                if left.kind() == "subscript" {
                    if let Some(sub) = left.child_by_field_name("subscript") {
                        walk_py_node(
                            root,
                            rel_path,
                            sub,
                            src,
                            scopes,
                            aliases_out,
                            calls_out,
                            refs_out,
                        );
                    }
                } else if scopes.len() == 1
                    && !collect_py_constant_targets_in_stmt(n, src).is_empty()
                {
                    let targets = collect_py_constant_targets_in_stmt(n, src);
                    if let Some(cur) = scopes.last_mut() {
                        for (nm, _, _, _) in targets {
                            cur.insert(nm, PyScopeBinding::LocalConst);
                        }
                    }
                } else if let Some(cur) = scopes.last_mut() {
                    bind_py_pattern_vars(left, src, cur);
                }
            }
        }
        "augmented_assignment" => {
            if let Some(right) = n.child_by_field_name("right") {
                walk_py_node(
                    root,
                    rel_path,
                    right,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            if let Some(left) = n.child_by_field_name("left") {
                if left.kind() == "subscript" {
                    if let Some(sub) = left.child_by_field_name("subscript") {
                        walk_py_node(
                            root,
                            rel_path,
                            sub,
                            src,
                            scopes,
                            aliases_out,
                            calls_out,
                            refs_out,
                        );
                    }
                } else if let Some(cur) = scopes.last_mut() {
                    bind_py_pattern_vars(left, src, cur);
                }
            }
        }
        "named_expression" => {
            if let Some(val) = n.child_by_field_name("value") {
                walk_py_node(
                    root,
                    rel_path,
                    val,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
            if let Some(nm) = n.child_by_field_name("name") {
                if let Some(cur) = scopes.last_mut() {
                    bind_py_pattern_vars(nm, src, cur);
                }
            }
        }
        "keyword_argument" => {
            if let Some(val) = n.child_by_field_name("value") {
                walk_py_node(
                    root,
                    rel_path,
                    val,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
        }
        "call" => {
            record_py_call(root, rel_path, n, src, scopes, calls_out);
            if let Some(func) = n.child_by_field_name("function") {
                if func.kind() == "attribute" {
                    if let Some(obj) = func.child_by_field_name("object") {
                        walk_py_node(
                            root,
                            rel_path,
                            obj,
                            src,
                            scopes,
                            aliases_out,
                            calls_out,
                            refs_out,
                        );
                    }
                } else if func.kind() != "identifier" {
                    walk_py_node(
                        root,
                        rel_path,
                        func,
                        src,
                        scopes,
                        aliases_out,
                        calls_out,
                        refs_out,
                    );
                }
            }
            if let Some(args) = n.child_by_field_name("arguments") {
                walk_py_node(
                    root,
                    rel_path,
                    args,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
        }
        "attribute" => {
            if !record_py_attr_ref(root, rel_path, n, src, scopes, refs_out) {
                if let Some(obj) = n.child_by_field_name("object") {
                    walk_py_node(
                        root,
                        rel_path,
                        obj,
                        src,
                        scopes,
                        aliases_out,
                        calls_out,
                        refs_out,
                    );
                }
            }
        }
        "identifier" => {
            record_py_ident_ref(root, rel_path, n, src, scopes, refs_out);
        }
        _ => {
            let mut w = n.walk();
            for ch in n.named_children(&mut w) {
                walk_py_node(
                    root,
                    rel_path,
                    ch,
                    src,
                    scopes,
                    aliases_out,
                    calls_out,
                    refs_out,
                );
            }
        }
    }
}

pub fn extract_python_scope_calls_and_refs(
    root: &Path,
    root_node: Node,
    src: &[u8],
    rel_path: &str,
) -> (
    Vec<PythonAliasRecord>,
    Vec<PythonCallSite>,
    Vec<PythonRefSite>,
) {
    let mut scopes = vec![HashMap::new()];
    let mut aliases_out = Vec::new();
    let mut calls_out = Vec::new();
    let mut refs_out = Vec::new();
    walk_py_node(
        root,
        rel_path,
        root_node,
        src,
        &mut scopes,
        &mut aliases_out,
        &mut calls_out,
        &mut refs_out,
    );
    (aliases_out, calls_out, refs_out)
}

pub fn extract_python_scope_and_calls(
    root: &Path,
    root_node: Node,
    src: &[u8],
    rel_path: &str,
) -> (Vec<PythonAliasRecord>, Vec<PythonCallSite>) {
    let (aliases, calls, _) = extract_python_scope_calls_and_refs(root, root_node, src, rel_path);
    (aliases, calls)
}

pub fn append_python_constant_ref_relationships(
    refs: &[PythonRefSite],
    source_path: &str,
    rels: &mut Vec<Relationship>,
) {
    let mut seen: HashSet<(usize, String, String)> = HashSet::new();
    for r in refs {
        if r.is_locally_shadowed {
            continue;
        }
        if r.local_def_same_file {
            if is_upper_snake_case_const(&r.ref_name)
                && seen.insert((r.line, r.ref_name.clone(), "LOCAL".to_string()))
            {
                rels.push(Relationship {
                    source: source_path.into(),
                    target: r.ref_name.clone(),
                    kind: "REFERENCES".into(),
                    evidence: "PYTHON_CONSTANT_REFERENCE".into(),
                    confidence: 0.94,
                    line: r.line,
                    is_external: false,
                });
            }
            continue;
        }
        if r.resolved_is_external {
            let sym_name = r.resolved_target_symbol.as_deref().unwrap_or(&r.ref_name);
            if is_upper_snake_case_const(sym_name) {
                let mod_pkg = r.resolved_target_module.as_deref().unwrap_or("external");
                let target = format!("{mod_pkg}::{sym_name}");
                if seen.insert((r.line, target.clone(), "EXT".to_string())) {
                    rels.push(Relationship {
                        source: source_path.into(),
                        target,
                        kind: "REFERENCES".into(),
                        evidence: "PYTHON_EXTERNAL_CONSTANT_REF".into(),
                        confidence: 0.85,
                        line: r.line,
                        is_external: true,
                    });
                }
            }
            continue;
        }
        if let Some(ref sym_name) = r.resolved_target_symbol {
            if !is_upper_snake_case_const(sym_name) && !is_upper_snake_case_const(&r.ref_name) {
                continue;
            }
            if r.resolved_target_file.is_some() {
                if seen.insert((r.line, sym_name.clone(), "RES".to_string())) {
                    rels.push(Relationship {
                        source: source_path.into(),
                        target: sym_name.clone(),
                        kind: "REFERENCES".into(),
                        evidence: "PYTHON_CONSTANT_REFERENCE".into(),
                        confidence: 0.95,
                        line: r.line,
                        is_external: false,
                    });
                }
            } else if r.resolved_target_module.is_some() {
                if seen.insert((r.line, sym_name.clone(), "UNRES".to_string())) {
                    rels.push(Relationship {
                        source: source_path.into(),
                        target: sym_name.clone(),
                        kind: "REFERENCES".into(),
                        evidence: "PYTHON_UNRESOLVED_ALIAS_REF".into(),
                        confidence: 0.55,
                        line: r.line,
                        is_external: false,
                    });
                }
            }
        }
    }
}

pub fn apply_python_call_resolutions(calls: &[PythonCallSite], rels: &mut Vec<Relationship>) {
    let mut used = vec![false; calls.len()];
    for r in rels.iter_mut() {
        if r.kind != "CALLS" {
            continue;
        }
        let Some((idx, site)) = calls
            .iter()
            .enumerate()
            .find(|(i, c)| !used[*i] && c.line == r.line && c.callee_name == r.target)
        else {
            continue;
        };
        used[idx] = true;

        if site.local_def_same_file {
            r.is_external = false;
            continue;
        }
        if site.is_locally_shadowed {
            r.evidence = "PYTHON_SHADOWED_LOCAL_CALL".into();
            r.is_external = false;
            continue;
        }
        if site.resolved_is_external {
            let mod_pkg = site.resolved_target_module.as_deref().unwrap_or("external");
            r.target = format!("{mod_pkg}::{}", site.callee_name);
            r.evidence = "PYTHON_EXTERNAL_CALL".into();
            r.is_external = true;
            continue;
        }
        if site.resolved_target_file.is_some() {
            if let Some(ref sym) = site.resolved_target_symbol {
                r.target = sym.clone();
                r.is_external = false;
                if sym != &site.callee_name {
                    r.evidence = "PYTHON_ALIASED_CALL".into();
                }
            }
        } else if site.resolved_target_module.is_some() {
            r.evidence = "PYTHON_UNRESOLVED_ALIAS_CALL".into();
            r.is_external = false;
        }
    }
}

fn collect_ts_pattern_idents(node: Node, src: &[u8], out: &mut HashSet<String>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            let name = node_text(node, src).trim().to_string();
            if !name.is_empty() {
                out.insert(name);
            }
        }
        "pair_pattern" => {
            if let Some(val) = node.child_by_field_name("value") {
                collect_ts_pattern_idents(val, src, out);
            }
        }
        "object_assignment_pattern" | "assignment_pattern" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_ts_pattern_idents(left, src, out);
            }
        }
        _ => {
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                collect_ts_pattern_idents(ch, src, out);
            }
        }
    }
}

fn collect_ts_scope_bindings(node: Node, src: &[u8], out: &mut HashSet<String>) {
    let mut w = node.walk();
    for ch in node.named_children(&mut w) {
        match ch.kind() {
            "lexical_declaration" | "variable_declaration" => {
                let mut vw = ch.walk();
                for decl in ch.named_children(&mut vw) {
                    if decl.kind() == "variable_declarator" {
                        if let Some(nm) = decl.child_by_field_name("name") {
                            collect_ts_pattern_idents(nm, src, out);
                        }
                    }
                }
            }
            "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "abstract_class_declaration" => {
                if let Some(nm) = ch.child_by_field_name("name") {
                    let s = node_text(nm, src).trim().to_string();
                    if !s.is_empty() {
                        out.insert(s);
                    }
                }
            }
            "export_statement" => {
                if ch.child_by_field_name("source").is_none() {
                    collect_ts_scope_bindings(ch, src, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_ts_param_bindings(fn_node: Node, src: &[u8], out: &mut HashSet<String>) {
    if let Some(params) = fn_node.child_by_field_name("parameters") {
        let mut w = params.walk();
        for ch in params.named_children(&mut w) {
            if let Some(pat) = ch.child_by_field_name("pattern") {
                collect_ts_pattern_idents(pat, src, out);
            } else {
                collect_ts_pattern_idents(ch, src, out);
            }
        }
    }
    if let Some(param) = fn_node.child_by_field_name("parameter") {
        collect_ts_pattern_idents(param, src, out);
    }
}

struct TsConstRefContext<'a> {
    path: &'a str,
    src: &'a [u8],
    imported_named: &'a HashMap<String, (String, String)>,
    imported_namespaces: &'a HashMap<String, String>,
    local_consts: &'a HashSet<String>,
    scope_stack: Vec<HashSet<String>>,
    seen: HashSet<(usize, String)>,
    out_rels: &'a mut Vec<Relationship>,
}

impl<'a> TsConstRefContext<'a> {
    fn is_shadowed(&self, name: &str) -> bool {
        self.scope_stack.iter().rev().any(|s| s.contains(name))
    }

    fn emit_if_candidate(&mut self, ident: &str, line: usize) {
        if self.is_shadowed(ident) {
            return;
        }
        let target = if let Some((mod_target, orig_name)) = self.imported_named.get(ident) {
            format!("{mod_target}::{orig_name}")
        } else if self.local_consts.contains(ident) {
            format!("{}::{ident}", self.path)
        } else {
            return;
        };
        if self.seen.insert((line, target.clone())) {
            self.out_rels.push(Relationship {
                source: self.path.into(),
                target,
                kind: "REFERENCES".into(),
                evidence: "TS_CONSTANT_REFERENCE".into(),
                confidence: 0.94,
                line,
                is_external: false,
            });
        }
    }

    fn emit_namespace_member(&mut self, ns_ident: &str, member_ident: &str, line: usize) {
        if self.is_shadowed(ns_ident) {
            return;
        }
        if let Some(mod_target) = self.imported_namespaces.get(ns_ident) {
            let target = format!("{mod_target}::{member_ident}");
            if self.seen.insert((line, target.clone())) {
                self.out_rels.push(Relationship {
                    source: self.path.into(),
                    target,
                    kind: "REFERENCES".into(),
                    evidence: "TS_CONSTANT_REFERENCE".into(),
                    confidence: 0.94,
                    line,
                    is_external: false,
                });
            }
        }
    }

    fn walk_node(&mut self, n: Node, skip_ident_node_id: Option<usize>) {
        match n.kind() {
            // Never treat import specifiers, heritage clauses, or type annotations as runtime constant references
            "import_statement"
            | "class_heritage"
            | "extends_clause"
            | "implements_clause"
            | "extends_type_clause"
            | "type_annotation"
            | "type_alias_declaration"
            | "interface_declaration"
            | "type_parameters"
            | "type_arguments" => return,
            "export_statement" if n.child_by_field_name("source").is_some() => return,
            "new_expression" => {
                // Skip bare constructor identifier (`new Foo(...)` is handled as TS_NEW_EXPRESSION), keep args
                let ctor_skip_id = n
                    .child_by_field_name("constructor")
                    .filter(|c| c.kind() == "identifier")
                    .map(|c| c.id());
                let mut w = n.walk();
                for ch in n.named_children(&mut w) {
                    self.walk_node(ch, ctor_skip_id);
                }
                return;
            }
            "statement_block" => {
                let mut local = HashSet::new();
                collect_ts_scope_bindings(n, self.src, &mut local);
                self.scope_stack.push(local);
                let mut w = n.walk();
                for ch in n.named_children(&mut w) {
                    self.walk_node(ch, None);
                }
                self.scope_stack.pop();
                return;
            }
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition" => {
                let mut params = HashSet::new();
                collect_ts_param_bindings(n, self.src, &mut params);
                self.scope_stack.push(params);
                if let Some(body) = n.child_by_field_name("body") {
                    self.walk_node(body, None);
                }
                self.scope_stack.pop();
                return;
            }
            "catch_clause" => {
                let mut bindings = HashSet::new();
                if let Some(p) = n.child_by_field_name("parameter") {
                    collect_ts_pattern_idents(p, self.src, &mut bindings);
                }
                self.scope_stack.push(bindings);
                if let Some(body) = n.child_by_field_name("body") {
                    self.walk_node(body, None);
                }
                self.scope_stack.pop();
                return;
            }
            "variable_declarator" => {
                if let Some(val) = n.child_by_field_name("value") {
                    self.walk_node(val, None);
                }
                return;
            }
            "pair" => {
                if let Some(val) = n.child_by_field_name("value") {
                    self.walk_node(val, None);
                }
                return;
            }
            "call_expression" => {
                // Skip bare callee ident (`foo(...)` is handled as CALLS), but keep args and member receivers
                let fn_skip_id = n
                    .child_by_field_name("function")
                    .filter(|f| f.kind() == "identifier")
                    .map(|f| f.id());
                let mut w = n.walk();
                for ch in n.named_children(&mut w) {
                    self.walk_node(ch, fn_skip_id);
                }
                return;
            }
            "member_expression" => {
                if let (Some(obj), Some(prop)) = (
                    n.child_by_field_name("object"),
                    n.child_by_field_name("property"),
                ) {
                    let line = n.start_position().row + 1;
                    if obj.kind() == "identifier"
                        && matches!(prop.kind(), "property_identifier" | "identifier")
                    {
                        let obj_txt = node_text(obj, self.src).trim().to_string();
                        let prop_txt = node_text(prop, self.src).trim().to_string();
                        self.emit_namespace_member(&obj_txt, &prop_txt, line);
                    }
                    self.walk_node(obj, None);
                }
                return;
            }
            "shorthand_property_identifier" | "identifier" => {
                if skip_ident_node_id == Some(n.id()) {
                    return;
                }
                let txt = node_text(n, self.src).trim().to_string();
                let line = n.start_position().row + 1;
                if !txt.is_empty() {
                    self.emit_if_candidate(&txt, line);
                }
                return;
            }
            _ => {}
        }
        let mut w = n.walk();
        for ch in n.named_children(&mut w) {
            self.walk_node(ch, None);
        }
    }
}

/// Extract TypeScript constant usage references (`import { C }`, `import * as ns -> ns.C`, and local `CONSTANT`s)
/// while strictly ignoring unused imports, type annotations, object keys, and locally shadowed names.
pub fn append_ts_constant_ref_relationships(
    root: &Path,
    root_node: Node,
    src: &[u8],
    path: &str,
    symbols: &[Symbol],
    rels: &mut Vec<Relationship>,
) {
    let mut imported_named: HashMap<String, (String, String)> = HashMap::new();
    let mut imported_namespaces: HashMap<String, String> = HashMap::new();

    let mut stack = vec![root_node];
    while let Some(node) = stack.pop() {
        if node.kind() == "import_statement" {
            // Skip `import type ...` statement completely
            let is_stmt_type_only = node
                .children(&mut node.walk())
                .any(|c| c.kind() == "type" || node_text(c, src).trim() == "type");
            if is_stmt_type_only {
                continue;
            }
            let Some(src_node) = node.child_by_field_name("source") else {
                continue;
            };
            let raw = node_text(src_node, src);
            let spec = raw.trim_matches(|c| c == '\'' || c == '"' || c == ' ');
            if spec.is_empty() {
                continue;
            }
            let resolved_mod = {
                let raw_target = resolve_import_path(path, spec);
                if is_known_external_package(&raw_target, "typescript") {
                    continue;
                }
                probe_ts_path_on_disk(root, path, &raw_target).unwrap_or(raw_target)
            };

            let mut w = node.walk();
            for ch in node.children(&mut w) {
                if ch.kind() == "import_clause" {
                    let mut ic = ch.walk();
                    for ic_child in ch.children(&mut ic) {
                        if ic_child.kind() == "namespace_import" {
                            if let Some(ns_id) = ic_child
                                .children(&mut ic_child.walk())
                                .filter(|c| c.kind() == "identifier")
                                .last()
                            {
                                let alias = node_text(ns_id, src).trim().to_string();
                                if !alias.is_empty() {
                                    imported_namespaces.insert(alias, resolved_mod.clone());
                                }
                            }
                        } else if ic_child.kind() == "named_imports" {
                            let mut ni = ic_child.walk();
                            for spec_node in ic_child.children(&mut ni) {
                                if spec_node.kind() != "import_specifier" {
                                    continue;
                                }
                                let spec_is_type = spec_node
                                    .children(&mut spec_node.walk())
                                    .any(|c| node_text(c, src).trim() == "type");
                                if spec_is_type {
                                    continue;
                                }
                                let orig = spec_node
                                    .child_by_field_name("name")
                                    .map(|x| node_text(x, src).trim().to_string())
                                    .unwrap_or_default();
                                let local = spec_node
                                    .child_by_field_name("alias")
                                    .map(|x| node_text(x, src).trim().to_string())
                                    .unwrap_or_else(|| orig.clone());
                                if !orig.is_empty() && !local.is_empty() {
                                    imported_named.insert(local, (resolved_mod.clone(), orig));
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            stack.push(ch);
        }
    }

    let local_consts: HashSet<String> = symbols
        .iter()
        .filter(|s| s.kind.eq_ignore_ascii_case("CONSTANT"))
        .map(|s| s.name.clone())
        .collect();

    if imported_named.is_empty() && imported_namespaces.is_empty() && local_consts.is_empty() {
        return;
    }

    let mut ctx = TsConstRefContext {
        path,
        src,
        imported_named: &imported_named,
        imported_namespaces: &imported_namespaces,
        local_consts: &local_consts,
        scope_stack: Vec::new(),
        seen: HashSet::new(),
        out_rels: rels,
    };
    ctx.walk_node(root_node, None);
}

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use engram::constitution::load_constitution;
use serde_json::Value;

struct TempRepo {
    path: PathBuf,
}

impl TempRepo {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4()));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.path.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }

    fn root(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_engram(root: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .expect("engram command failed to spawn");
    assert!(
        out.status.success(),
        "engram {:?} failed: stderr={}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from engram {:?}: {e}\nstdout={}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn assert_no_leaked_boilerplate(constitution: &str) {
    for banned in [
        "component.ts",
        "window.fetch",
        "ApiService",
        "src/domain/**",
        "src/infrastructure/**",
        "modular-clean",
        "No direct fetch in components",
        "Domain boundary isolation",
    ] {
        assert!(
            !constitution.contains(banned),
            "unexpected framework/domain boilerplate `{banned}` in constitution:\n{constitution}"
        );
    }
}

fn read_generated(root: &Path) -> (String, String, String) {
    let c = fs::read_to_string(root.join(".engram/constitution.yaml")).unwrap();
    let cfg = fs::read_to_string(root.join(".engram/config.yaml")).unwrap();
    let ig = fs::read_to_string(root.join(".engramignore")).unwrap();
    (c, cfg, ig)
}

#[test]
fn test_r10_4_python_repositories_scenarios_1_through_5() {
    // 1. Pure Python library (Click-like)
    let pure_lib = TempRepo::new("r10_4_py_lib");
    pure_lib.write(
        "pyproject.toml",
        "[project]\nname = \"mycli\"\nversion = \"1.0.0\"\n",
    );
    pure_lib.write("src/mycli/__init__.py", "");
    pure_lib.write(
        "src/mycli/utils.py",
        "def format_name(x: str) -> str:\n    return x.strip()\n",
    );
    let init_pure = run_engram(pure_lib.root(), &["init"]);
    assert_eq!(init_pure["initialized"], true);
    assert_eq!(init_pure["detected_framework"], Value::Null);
    let (c, cfg, ig) = read_generated(pure_lib.root());
    assert_no_leaked_boilerplate(&c);
    assert!(c.contains("rules: []"));
    assert!(c.contains("General guidance:"));
    assert!(cfg.contains("languages: [python]"));
    assert!(!cfg.contains("detected_framework:"));
    assert!(!ig.contains("node_modules/"));
    assert!(!ig.contains("*.min.js"));
    assert!(ig.contains("__pycache__/"));
    assert!(load_constitution(pure_lib.root()).unwrap().is_empty());

    // Context compilation on Python library must contain zero leaked constraints
    let _ = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("-C")
        .arg(pure_lib.root())
        .arg("analyze")
        .output()
        .unwrap();
    let ctx = run_engram(
        pure_lib.root(),
        &["--json", "context", "format name in utils"],
    );
    assert_eq!(ctx["constraints"].as_array().unwrap().len(), 0);

    // 2. Flask application
    let flask_repo = TempRepo::new("r10_4_flask");
    flask_repo.write("requirements.txt", "flask>=3.0.0\npytest==8.0.0\n");
    flask_repo.write("app.py", "from flask import Flask\napp = Flask(__name__)\n");
    let init_flask = run_engram(flask_repo.root(), &["init"]);
    assert_eq!(init_flask["detected_framework"], "flask");
    let (c_f, cfg_f, _) = read_generated(flask_repo.root());
    assert_no_leaked_boilerplate(&c_f);
    assert!(!c_f.contains("react"));
    assert!(!c_f.contains("angular"));
    assert!(c_f.contains("Framework guidance (flask):"));
    assert!(cfg_f.contains("detected_framework: flask"));
    assert!(load_constitution(flask_repo.root()).unwrap().is_empty());

    // 3. Django application
    let django_repo = TempRepo::new("r10_4_django");
    django_repo.write("requirements.txt", "Django==5.0.1\n");
    django_repo.write(
        "manage.py",
        "import os\nos.environ.setdefault('DJANGO_SETTINGS_MODULE', 'proj.settings')\n",
    );
    django_repo.write("proj/views.py", "def index(request):\n    return None\n");
    let init_dj = run_engram(django_repo.root(), &["init"]);
    assert_eq!(init_dj["detected_framework"], "django");
    let (c_d, cfg_d, _) = read_generated(django_repo.root());
    assert_no_leaked_boilerplate(&c_d);
    assert!(!c_d.contains("react"));
    assert!(!c_d.contains("flask"));
    assert!(c_d.contains("Framework guidance (django):"));
    assert!(cfg_d.contains("detected_framework: django"));

    // 4. Python project containing a directory named `domain`
    let py_domain = TempRepo::new("r10_4_py_domain");
    py_domain.write("src/domain/__init__.py", "");
    py_domain.write("src/domain/entities.py", "class User:\n    pass\n");
    py_domain.write("src/infrastructure/db.py", "def connect():\n    return 1\n");
    let init_dom = run_engram(py_domain.root(), &["init"]);
    assert_eq!(init_dom["detected_framework"], Value::Null);
    let (c_dom, cfg_dom, _) = read_generated(py_domain.root());
    assert_no_leaked_boilerplate(&c_dom);
    assert!(cfg_dom.contains("languages: [python]"));
    assert!(load_constitution(py_domain.root()).unwrap().is_empty());

    // 5. Python project with no framework indicators
    let py_plain = TempRepo::new("r10_4_py_plain");
    py_plain.write("main.py", "print('hello')\n");
    py_plain.write("helpers.py", "def add(a, b):\n    return a + b\n");
    let init_plain = run_engram(py_plain.root(), &["init"]);
    assert_eq!(init_plain["detected_framework"], Value::Null);
    let (c_p, _, ig_p) = read_generated(py_plain.root());
    assert_no_leaked_boilerplate(&c_p);
    assert!(!ig_p.contains("node_modules/"));
    assert!(load_constitution(py_plain.root()).unwrap().is_empty());
}

#[test]
fn test_r10_4_js_ts_repositories_scenarios_6_through_10() {
    // 6. Generic JavaScript project
    let js_repo = TempRepo::new("r10_4_js_generic");
    js_repo.write(
        "package.json",
        r#"{"name": "util-js", "dependencies": {"lodash": "^4.17.21"}}"#,
    );
    js_repo.write("src/index.js", "export const sum = (a, b) => a + b;\n");
    let init_js = run_engram(js_repo.root(), &["init"]);
    assert_eq!(init_js["detected_framework"], Value::Null);
    let (c_js, _, _) = read_generated(js_repo.root());
    assert_no_leaked_boilerplate(&c_js);
    assert!(!c_js.contains("react"));
    assert!(!c_js.contains("angular"));
    assert!(c_js.contains("rules: []"));

    // 7. Generic TypeScript project (must NOT assume Angular or React)
    let ts_repo = TempRepo::new("r10_4_ts_generic");
    ts_repo.write("tsconfig.json", r#"{"compilerOptions": {"strict": true}}"#);
    ts_repo.write(
        "package.json",
        r#"{"name": "ts-lib", "devDependencies": {"typescript": "^5.0.0"}}"#,
    );
    ts_repo.write(
        "src/index.ts",
        "export function greet(name: string): string { return name; }\n",
    );
    let init_ts = run_engram(ts_repo.root(), &["init"]);
    assert_eq!(init_ts["detected_framework"], Value::Null);
    let (c_ts, _, _) = read_generated(ts_repo.root());
    assert_no_leaked_boilerplate(&c_ts);
    assert!(!c_ts.contains("react"));
    assert!(!c_ts.contains("angular"));
    assert!(c_ts.contains("rules: []"));

    // 8. React project with reliable manifest evidence
    let react_repo = TempRepo::new("r10_4_react");
    react_repo.write(
        "package.json",
        r#"{"name": "web-ui", "dependencies": {"react": "^18.2.0", "react-dom": "^18.2.0"}}"#,
    );
    react_repo.write("src/App.tsx", "export function App() { return null; }\n");
    let init_r = run_engram(react_repo.root(), &["init"]);
    assert_eq!(init_r["detected_framework"], "react");
    let (c_r, cfg_r, _) = read_generated(react_repo.root());
    assert_no_leaked_boilerplate(&c_r);
    assert!(c_r.contains("Framework guidance (react):"));
    assert!(!c_r.contains("angular"));
    assert!(cfg_r.contains("detected_framework: react"));

    // 9. Angular project with reliable manifest/configuration evidence
    let ng_repo = TempRepo::new("r10_4_angular");
    ng_repo.write("angular.json", r#"{"version": 1, "projects": {}}"#);
    ng_repo.write(
        "package.json",
        r#"{"name": "ng-app", "dependencies": {"@angular/core": "^17.0.0"}}"#,
    );
    ng_repo.write("src/app/app.component.ts", "export class AppComponent {}\n");
    let init_ng = run_engram(ng_repo.root(), &["init"]);
    assert_eq!(init_ng["detected_framework"], "angular");
    let (c_ng, cfg_ng, _) = read_generated(ng_repo.root());
    assert!(c_ng.contains("Framework guidance (angular):"));
    assert!(!c_ng.contains("RULE-001"));
    assert!(!c_ng.contains("react"));
    assert!(cfg_ng.contains("detected_framework: angular"));

    // 10. Express application
    let exp_repo = TempRepo::new("r10_4_express");
    exp_repo.write(
        "package.json",
        r#"{"name": "api", "dependencies": {"express": "^4.19.0"}}"#,
    );
    exp_repo.write("src/server.js", "export function start() {}\n");
    let init_e = run_engram(exp_repo.root(), &["init"]);
    assert_eq!(init_e["detected_framework"], "express");
    let (c_e, cfg_e, _) = read_generated(exp_repo.root());
    assert_no_leaked_boilerplate(&c_e);
    assert!(c_e.contains("Framework guidance (express):"));
    assert!(!c_e.contains("react"));
    assert!(cfg_e.contains("detected_framework: express"));
}

#[test]
fn test_r10_4_other_languages_scenarios_11_through_14() {
    // 11. Rust
    let rs_repo = TempRepo::new("r10_4_rust");
    rs_repo.write(
        "Cargo.toml",
        "[package]\nname = \"r\"\nversion = \"0.1.0\"\n",
    );
    rs_repo.write("src/main.rs", "fn main() {}\n");
    let init_rs = run_engram(rs_repo.root(), &["init"]);
    assert_eq!(init_rs["detected_framework"], Value::Null);
    let (c, cfg, ig) = read_generated(rs_repo.root());
    assert_no_leaked_boilerplate(&c);
    assert!(cfg.contains("languages: [rust]"));
    assert!(ig.contains("target/"));
    assert!(!ig.contains("node_modules/"));

    // 12. Go
    let go_repo = TempRepo::new("r10_4_go");
    go_repo.write("go.mod", "module example.com/svc\n\ngo 1.22\n");
    go_repo.write("main.go", "package main\nfunc main() {}\n");
    let init_go = run_engram(go_repo.root(), &["init"]);
    assert_eq!(init_go["detected_framework"], Value::Null);
    let (c, cfg, ig) = read_generated(go_repo.root());
    assert_no_leaked_boilerplate(&c);
    assert!(cfg.contains("languages: [go]"));
    assert!(ig.contains("vendor/"));
    assert!(!ig.contains("node_modules/"));

    // 13. Java
    let java_repo = TempRepo::new("r10_4_java");
    java_repo.write("pom.xml", "<project></project>\n");
    java_repo.write("src/Main.java", "public class Main {}\n");
    let init_j = run_engram(java_repo.root(), &["init"]);
    assert_eq!(init_j["detected_framework"], Value::Null);
    let (c, cfg, ig) = read_generated(java_repo.root());
    assert_no_leaked_boilerplate(&c);
    assert!(cfg.contains("languages: [java]"));
    assert!(ig.contains("target/"));

    // 14. C#
    let cs_repo = TempRepo::new("r10_4_csharp");
    cs_repo.write(
        "Demo.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\"></Project>\n",
    );
    cs_repo.write("Program.cs", "class Program { static void Main() {} }\n");
    let init_cs = run_engram(cs_repo.root(), &["init"]);
    assert_eq!(init_cs["detected_framework"], Value::Null);
    let (c, cfg, ig) = read_generated(cs_repo.root());
    assert_no_leaked_boilerplate(&c);
    assert!(cfg.contains("languages: [csharp]"));
    assert!(ig.contains("obj/"));
}

#[test]
fn test_r10_4_edge_cases_and_preservation_scenarios_15_through_24() {
    // 15. Empty repository & 18. Repeated determinism
    let empty_repo = TempRepo::new("r10_4_empty");
    let res1 = run_engram(empty_repo.root(), &["init"]);
    assert_eq!(res1["initialized"], true);
    assert_eq!(res1["detected_framework"], Value::Null);
    let (c1, cfg1, ig1) = read_generated(empty_repo.root());
    assert_no_leaked_boilerplate(&c1);
    assert!(c1.contains("rules: []"));
    let res2 = run_engram(empty_repo.root(), &["init"]);
    assert_eq!(res2["initialized"], true);
    let (c2, cfg2, ig2) = read_generated(empty_repo.root());
    assert_eq!(c1, c2);
    assert_eq!(cfg1, cfg2);
    assert_eq!(ig1, ig2);

    // 16. Ambiguous / mixed-language repository
    let mixed_repo = TempRepo::new("r10_4_mixed");
    mixed_repo.write("app.py", "def f():\n    return 1\n");
    mixed_repo.write("mod.ts", "export const x = 1;\n");
    mixed_repo.write("lib.rs", "pub fn r() {}\n");
    let init_m = run_engram(mixed_repo.root(), &["init"]);
    assert_eq!(init_m["detected_framework"], Value::Null);
    let (c_m, cfg_m, _) = read_generated(mixed_repo.root());
    assert_no_leaked_boilerplate(&c_m);
    assert!(cfg_m.contains("python") && cfg_m.contains("rust") && cfg_m.contains("typescript"));

    // 17 & 19. Existing custom constitution (.yaml & .yml), custom config, custom .engramignore preserved
    let custom_repo = TempRepo::new("r10_4_custom_yaml");
    let custom_const = "schema_version: 1\nrules:\n  - id: CUSTOM-01\n    name: \"Custom\"\n    type: PATTERN\n    severity: WARNING\n    pattern: \"TODO\"\n";
    let custom_cfg = "schema_version: 1\ndefault_token_budget: 2400\n";
    let custom_ig = "SECRET:.custom_secret\n";
    custom_repo.write(".engram/constitution.yaml", custom_const);
    custom_repo.write(".engram/config.yaml", custom_cfg);
    custom_repo.write(".engramignore", custom_ig);
    custom_repo.write("app.py", "x = 1\n");
    run_engram(custom_repo.root(), &["init"]);
    let (c_after, cfg_after, ig_after) = read_generated(custom_repo.root());
    assert_eq!(c_after, custom_const);
    assert_eq!(cfg_after, custom_cfg);
    assert_eq!(ig_after, custom_ig);

    let yml_repo = TempRepo::new("r10_4_custom_yml");
    let custom_yml = "schema_version: 1\nrules:\n  - id: YML-01\n    name: \"Keep yml\"\n    type: PATTERN\n    severity: ERROR\n    pattern: \"eval\\\\(\"\n";
    yml_repo.write(".engram/constitution.yml", custom_yml);
    yml_repo.write("main.py", "print(1)\n");
    run_engram(yml_repo.root(), &["init"]);
    assert!(!yml_repo.root().join(".engram/constitution.yaml").exists());
    assert_eq!(
        fs::read_to_string(yml_repo.root().join(".engram/constitution.yml")).unwrap(),
        custom_yml
    );

    // 20, 21, 22. Misleading dirs, misleading filenames, and no recognizable framework
    let mislead = TempRepo::new("r10_4_misleading");
    mislead.write("react/helper.py", "def render():\n    return 'ok'\n");
    mislead.write("angular/service.py", "def run():\n    return 'ok'\n");
    mislead.write("domain/entities.py", "class Item:\n    pass\n");
    mislead.write(
        "fake.component.ts",
        "// single stray filename without angular.json or package.json\nexport const x = 1;\n",
    );
    mislead.write(
        "flask_notes.md",
        "Notes mentioning flask and django and react\n",
    );
    mislead.write(
        "pyproject.toml",
        "[project]\nname = \"flask-docs-helper\"\nversion = \"0.1.0\"\n",
    );
    let init_ml = run_engram(mislead.root(), &["init"]);
    assert_eq!(init_ml["detected_framework"], Value::Null);
    let (c_ml, _, _) = read_generated(mislead.root());
    assert_no_leaked_boilerplate(&c_ml);
    assert!(!c_ml.contains("Framework guidance"));

    // 23. Multiple conflicting framework indicators
    let multi_fw = TempRepo::new("r10_4_multi_fw");
    multi_fw.write(
        "package.json",
        r#"{"dependencies": {"react": "^18.0.0", "@angular/core": "^17.0.0"}}"#,
    );
    multi_fw.write("src/app.ts", "export const x = 1;\n");
    let init_mf = run_engram(multi_fw.root(), &["init"]);
    assert_eq!(init_mf["detected_framework"], Value::Null);
    let (c_mf, _, _) = read_generated(multi_fw.root());
    assert_no_leaked_boilerplate(&c_mf);
    assert!(!c_mf.contains("Framework guidance"));

    // 24. Conflicting or incomplete manifests (corrupt JSON & angular.json inside Python repo)
    let corrupt = TempRepo::new("r10_4_corrupt");
    corrupt.write("package.json", "{ invalid json !!!");
    corrupt.write("angular.json", "{}");
    corrupt.write("app.py", "def ok():\n    return True\n");
    let init_cor = run_engram(corrupt.root(), &["init"]);
    assert_eq!(init_cor["initialized"], true);
    assert_eq!(init_cor["detected_framework"], Value::Null);
    let (c_cor, _, _) = read_generated(corrupt.root());
    assert_no_leaked_boilerplate(&c_cor);
    assert!(!c_cor.contains("Framework guidance"));
}

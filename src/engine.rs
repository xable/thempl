//! Core templating engine: YAML variables + Jinja2 (minijinja) templates,
//! with behaviour mirroring the original Python `zenbu`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use minijinja::{AutoEscape, Environment, UndefinedBehavior, Value as MjValue};
use regex::Regex;
use serde_json::{Map as JsonMap, Value as Json};
use similar::{ChangeTag, TextDiff};
use walkdir::WalkDir;

// ---------------------------------------------------------------------------
// Default paths (XDG aware, like the original)
// ---------------------------------------------------------------------------

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home_dir().join(".config"),
    }
}

pub fn thempl_root() -> PathBuf {
    config_dir().join("thempl")
}

pub fn default_defaults_file() -> PathBuf {
    thempl_root().join("defaults.yaml")
}

pub fn default_var_sets_dir() -> PathBuf {
    thempl_root().join("variable_sets")
}

pub fn default_ignores_file() -> PathBuf {
    thempl_root().join("ignores.yaml")
}

pub fn default_templates_dir() -> PathBuf {
    thempl_root().join("templates")
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Recursively merge `src` into `dst`; values from `src` win, nested mappings
/// are merged (same as the original `deep_update_dict`).
pub fn deep_update(dst: &mut JsonMap<String, Json>, src: JsonMap<String, Json>) {
    for (key, value) in src {
        match (dst.get_mut(&key), value) {
            (Some(Json::Object(existing)), Json::Object(incoming)) => {
                deep_update(existing, incoming);
            }
            (_, value) => {
                dst.insert(key, value);
            }
        }
    }
}

fn render_var_value(
    env: &Environment<'_>,
    value: &Json,
    ctx: &MjValue,
    key: &str,
    warnings: &mut Vec<String>,
) -> Json {
    match value {
        Json::String(s) => match env.render_str(s, ctx) {
            Ok(rendered) => Json::String(rendered),
            Err(e) => {
                warnings.push(format!("Could not render variable \"{key}\": {e}"));
                value.clone()
            }
        },
        Json::Object(map) => {
            let mut out = JsonMap::new();
            for (k, v) in map {
                let child_key = format!("{key}.{k}");
                out.insert(
                    k.clone(),
                    render_var_value(env, v, ctx, &child_key, warnings),
                );
            }
            Json::Object(out)
        }
        Json::Array(items) => Json::Array(
            items
                .iter()
                .map(|v| render_var_value(env, v, ctx, key, warnings))
                .collect(),
        ),
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------
// Diffing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Header,
    Add,
    Del,
    Context,
    Notice,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

impl DiffLine {
    fn header(text: String) -> Self {
        Self {
            kind: DiffKind::Header,
            text,
        }
    }
}

/// Compute a unified diff between the current destination file and the newly
/// rendered content. Returns `(lines, changed, is_new_file)`.
pub fn diff_lines(dest: &Path, rendered: &str) -> (Vec<DiffLine>, bool, bool) {
    let old = match fs::read(dest) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => {
            return (
                vec![DiffLine {
                    kind: DiffKind::Notice,
                    text: format!(
                        "=== No destination file \"{}\" for comparison.",
                        dest.display()
                    ),
                }],
                true,
                true,
            );
        }
    };

    if old == rendered {
        return (Vec::new(), false, false);
    }

    let diff = TextDiff::from_lines(old.as_str(), rendered);
    let mut lines = Vec::new();
    lines.push(DiffLine::header(format!("--- {}", dest.display())));
    lines.push(DiffLine::header(format!(
        "+++ {} (rendered)",
        dest.display()
    )));

    for group in diff.grouped_ops(3) {
        let Some(first) = group.first() else { continue };
        let Some(last) = group.last() else { continue };
        let old_start = first.old_range().start;
        let old_end = last.old_range().end;
        let new_start = first.new_range().start;
        let new_end = last.new_range().end;
        lines.push(DiffLine::header(format!(
            "@@ -{},{} +{},{} @@",
            old_start + 1,
            old_end - old_start,
            new_start + 1,
            new_end - new_start
        )));
        for op in &group {
            for change in diff.iter_changes(op) {
                // Strip line terminators, including CRLF (`\r\n`), so control
                // characters never end up in rendered diff lines.
                let text = change.value().trim_end_matches('\n');
                let text = text.strip_suffix('\r').unwrap_or(text).to_string();
                match change.tag() {
                    ChangeTag::Equal => lines.push(DiffLine {
                        kind: DiffKind::Context,
                        text: format!(" {text}"),
                    }),
                    ChangeTag::Delete => lines.push(DiffLine {
                        kind: DiffKind::Del,
                        text: format!("-{text}"),
                    }),
                    ChangeTag::Insert => lines.push(DiffLine {
                        kind: DiffKind::Add,
                        text: format!("+{text}"),
                    }),
                }
            }
        }
    }

    (lines, true, false)
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

pub struct ThemplOpts {
    pub templates_path: PathBuf,
    pub dest_path: PathBuf,
    pub var_set_path: Option<PathBuf>,
    pub variable_files: Vec<String>,
    pub ignores_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct TemplateEntry {
    pub name: String,
    pub template_path: PathBuf,
    pub dest_path: PathBuf,
}

pub struct Rendered {
    pub entry: TemplateEntry,
    pub content: String,
}

pub enum Outcome {
    Ok(Rendered),
    Err { entry: TemplateEntry, error: String },
}

impl Outcome {
    pub fn entry(&self) -> &TemplateEntry {
        match self {
            Outcome::Ok(r) => &r.entry,
            Outcome::Err { entry, .. } => entry,
        }
    }

    pub fn status(&self) -> TemplateStatus {
        match self {
            Outcome::Err { .. } => TemplateStatus::Error,
            Outcome::Ok(r) => match fs::read(&r.entry.dest_path) {
                Ok(old) if old == r.content.as_bytes() => TemplateStatus::Unchanged,
                Ok(_) => TemplateStatus::Modified,
                Err(_) => TemplateStatus::New,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateStatus {
    Unchanged,
    Modified,
    New,
    Error,
}

pub struct Thempl {
    pub templates_path: PathBuf,
    pub dest_path: PathBuf,
    pub var_set_path: Option<PathBuf>,
    pub variable_files: Vec<String>,
    pub ignores_path: Option<PathBuf>,

    pub ignores: Vec<Regex>,
    pub env: Environment<'static>,
    pub raw_vars: JsonMap<String, Json>,
    pub vars: JsonMap<String, Json>,
    pub warnings: Vec<String>,
}

impl Thempl {
    pub fn new(opts: ThemplOpts) -> Result<Self> {
        if !opts.templates_path.exists() {
            bail!(
                "Was not found: \"{}\" (templates path)",
                opts.templates_path.display()
            );
        }
        if !opts.dest_path.exists() {
            bail!(
                "Was not found: \"{}\" (destination path)",
                opts.dest_path.display()
            );
        }
        if let Some(p) = &opts.var_set_path {
            if !p.exists() {
                bail!(
                    "Was not found: \"{}\" (variable set path)",
                    p.display()
                );
            }
        }
        if let Some(p) = &opts.ignores_path {
            if !p.exists() {
                bail!("Was not found: \"{}\" (ignores file)", p.display());
            }
        }

        let templates_path = fs::canonicalize(&opts.templates_path)
            .unwrap_or_else(|_| opts.templates_path.clone());

        let mut engine = Thempl {
            templates_path,
            dest_path: opts.dest_path,
            var_set_path: opts.var_set_path,
            variable_files: opts.variable_files,
            ignores_path: opts.ignores_path,
            ignores: Vec::new(),
            env: Environment::new(),
            raw_vars: JsonMap::new(),
            vars: JsonMap::new(),
            warnings: Vec::new(),
        };
        engine.refresh()?;
        Ok(engine)
    }

    fn build_env(&self) -> Environment<'static> {
        let mut env = Environment::new();
        // Custom loader instead of `minijinja::path_loader`: the built-in
        // loader rejects any path segment starting with `.` (hidden files),
        // which breaks dotfile templates like `.config/zathura/zathurarc`.
        // Dot segments are allowed here; traversal (`..`, absolute paths) is not.
        let root = self.templates_path.clone();
        env.set_loader(move |name: &str| {
            let rel = Path::new(name);
            let safe = !rel.is_absolute()
                && rel.components().all(|component| {
                    matches!(
                        component,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                });
            if !safe {
                return Ok(None);
            }
            match fs::read_to_string(root.join(rel)) {
                Ok(content) => Ok(Some(content)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(minijinja::Error::new(
                    minijinja::ErrorKind::InvalidOperation,
                    "could not read template",
                )
                .with_source(e)),
            }
        });
        env.set_keep_trailing_newline(true);
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        env.set_auto_escape_callback(|_| AutoEscape::None);
        env
    }

    fn load_ignores(&self, path: &Path) -> Result<Vec<Regex>> {
        let text = fs::read_to_string(path).map_err(|e| {
            anyhow!("Could not parse: \"{}\"\n{}", path.display(), e)
        })?;
        let parsed: Json = serde_yaml::from_str(&text)
            .map_err(|e| anyhow!("Could not parse: \"{}\"\n{}", path.display(), e))?;
        let Json::Array(items) = parsed else {
            bail!("Could not parse: \"{}\" (not in scalar format)", path.display());
        };
        let mut regexes = Vec::new();
        for item in items {
            let Json::String(pattern) = item else {
                bail!("Could not parse: \"{}\" (not in scalar format)", path.display());
            };
            // Python's re.match anchors at the start of the string.
            let anchored = format!("^(?:{pattern})");
            let re = Regex::new(&anchored).map_err(|e| {
                anyhow!("Could not parse: \"{}\"\n{}", path.display(), e)
            })?;
            regexes.push(re);
        }
        Ok(regexes)
    }

    pub fn resolve_variable_file(&self, name: &str) -> PathBuf {
        if let Some(var_dir) = &self.var_set_path {
            if !Path::new(name).exists() {
                return var_dir.join(format!("{name}.yaml"));
            }
        }
        PathBuf::from(name)
    }

    /// Reload ignores, variables and rebuild the template environment.
    pub fn refresh(&mut self) -> Result<()> {
        self.warnings.clear();

        // Ignores
        self.ignores = match &self.ignores_path {
            Some(path) if path.exists() => self.load_ignores(path)?,
            _ => Vec::new(),
        };

        // Template environment
        self.env = self.build_env();

        // Raw variables: YAML files in order.
        let mut raw: JsonMap<String, Json> = JsonMap::new();
        for name in self.variable_files.clone() {
            let path = self.resolve_variable_file(&name);
            let text = fs::read_to_string(&path).map_err(|_| {
                anyhow!(
                    "Was not found: \"{}\" (variables file)",
                    path.display()
                )
            })?;
            let parsed: Json = serde_yaml::from_str(&text).map_err(|e| {
                anyhow!("Could not parse: \"{}\"\n{}", path.display(), e)
            })?;
            let Json::Object(obj) = parsed else {
                bail!(
                    "Could not parse: \"{}\" (not in mapping format)",
                    path.display()
                );
            };
            deep_update(&mut raw, obj);
        }

        // Shallow one-pass rendering of variable strings.
        let raw_ctx = MjValue::from_serialize(&Json::Object(raw.clone()));
        let mut rendered = JsonMap::new();
        for (key, value) in &raw {
            let mut warnings = Vec::new();
            let rendered_value =
                render_var_value(&self.env, value, &raw_ctx, key, &mut warnings);
            self.warnings.extend(warnings);
            rendered.insert(key.clone(), rendered_value);
        }

        self.raw_vars = raw;
        self.vars = rendered;
        Ok(())
    }

    pub fn should_ignore(&self, name: &str) -> bool {
        self.ignores.iter().any(|re| re.is_match(name))
    }

    /// List available variable sets (paths relative to the var set dir,
    /// without the `.yaml` extension).
    pub fn var_sets(&self) -> Result<Vec<String>> {
        let Some(root) = &self.var_set_path else {
            bail!("No variable set path to list from.");
        };
        let mut out = Vec::new();
        for entry in WalkDir::new(root).follow_links(true) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            if self.should_ignore(&file_name) {
                continue;
            }
            let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
            let without_ext = rel.with_extension("");
            out.push(
                without_ext
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            );
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    pub fn templates(&self) -> Vec<TemplateEntry> {
        let mut entries = Vec::new();
        for entry in WalkDir::new(&self.templates_path).follow_links(true) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            if self.should_ignore(&file_name) {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&self.templates_path)
                .unwrap_or(entry.path());
            let name = rel
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let dest_path = self.dest_path.join(rel);
            entries.push(TemplateEntry {
                name,
                template_path: entry.path().to_path_buf(),
                dest_path,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    fn template_context(&self) -> MjValue {
        MjValue::from_serialize(&Json::Object(self.vars.clone()))
    }

    /// Render one template; `Err` strings are user-facing error messages.
    pub fn render_entry(&self, entry: &TemplateEntry, ctx: &MjValue) -> Result<String, String> {
        let template = self
            .env
            .get_template(&entry.name)
            .map_err(|e| e.to_string())?;
        template.render(ctx).map_err(|e| e.to_string())
    }

    /// Render every template, collecting both successes and errors.
    pub fn render_all(&self) -> Vec<Outcome> {
        let ctx = self.template_context();
        let mut outcomes = Vec::new();
        for entry in self.templates() {
            match self.render_entry(&entry, &ctx) {
                Ok(content) => outcomes.push(Outcome::Ok(Rendered { entry, content })),
                Err(error) => outcomes.push(Outcome::Err { entry, error }),
            }
        }
        outcomes
    }

    pub fn write_rendered(&self, rendered: &Rendered) -> Result<()> {
        let dest = &rendered.entry.dest_path;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        if dest.exists() {
            let _ = fs::remove_file(dest);
        }
        fs::write(dest, rendered.content.as_bytes())?;
        if let Ok(meta) = fs::metadata(&rendered.entry.template_path) {
            let _ = fs::set_permissions(dest, meta.permissions());
        }
        Ok(())
    }
}

/// Convenience for the TUI and CLI: render-and-write loop as plain messages
/// of `(success, message)`.
pub fn render_and_write_messages(engine: &Thempl, outcomes: &[Outcome]) -> Vec<(bool, String)> {
    let mut messages = Vec::new();
    for outcome in outcomes {
        match outcome {
            Outcome::Ok(rendered) => match engine.write_rendered(rendered) {
                Ok(()) => messages.push((
                    true,
                    format!(
                        "Successfully rendered \"{}\"",
                        rendered.entry.dest_path.display()
                    ),
                )),
                Err(e) => messages.push((
                    false,
                    format!(
                        "Could not write \"{}\": {e:#}",
                        rendered.entry.dest_path.display()
                    ),
                )),
            },
            Outcome::Err { entry, error } => messages.push((
                false,
                format!("Could not render \"{}\": {error}", entry.template_path.display()),
            )),
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("thempl-rs-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn deep_update_merges_nested_maps() {
        let mut base: JsonMap<String, Json> =
            serde_json::from_str(r##"{"colors":{"bg":"#000","fg":"#fff"},"font":"A","n":1}"##)
                .unwrap();
        let overlay: JsonMap<String, Json> =
            serde_json::from_str(r##"{"colors":{"bg":"#111"},"font":"B"}"##).unwrap();
        deep_update(&mut base, overlay);
        assert_eq!(base["colors"]["bg"], "#111");
        assert_eq!(base["colors"]["fg"], "#fff");
        assert_eq!(base["font"], "B");
        assert_eq!(base["n"], 1);
    }

    #[test]
    fn diff_detects_new_modified_and_unchanged() {
        let dir = temp_dir("diff");
        let dest = dir.join("out.conf");

        let (lines, changed, is_new) = diff_lines(&dest, "a\nb\n");
        assert!(changed && is_new);
        assert_eq!(lines[0].kind, DiffKind::Notice);

        fs::write(&dest, "a\nb\n").unwrap();
        let (lines, changed, is_new) = diff_lines(&dest, "a\nb\n");
        assert!(!changed && !is_new && lines.is_empty());

        let (lines, changed, is_new) = diff_lines(&dest, "a\nc\n");
        assert!(changed && !is_new);
        assert!(lines
            .iter()
            .any(|l| l.kind == DiffKind::Add && l.text == "+c"));
        assert!(lines
            .iter()
            .any(|l| l.kind == DiffKind::Del && l.text == "-b"));
        assert!(lines.iter().any(|l| l.kind == DiffKind::Header));

        // CRLF files: line terminators must not leak into diff text.
        fs::write(&dest, "a\r\nb\r\n").unwrap();
        let (lines, changed, is_new) = diff_lines(&dest, "a\r\nc\r\n");
        assert!(changed && !is_new);
        assert!(lines.iter().all(|l| !l.text.contains('\r')));
        assert!(lines
            .iter()
            .any(|l| l.kind == DiffKind::Add && l.text == "+c"));
        assert!(lines
            .iter()
            .any(|l| l.kind == DiffKind::Del && l.text == "-b"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_templates_in_hidden_directories() {
        let root = temp_dir("hidden");
        let templates = root.join("templates");
        let dest = root.join("dest");
        fs::create_dir_all(templates.join(".config/zathura")).unwrap();
        fs::create_dir_all(templates.join(".config/parts")).unwrap();
        fs::create_dir_all(&dest).unwrap();

        fs::write(
            templates.join(".config/zathura/zathurarc"),
            "set default-fg \"{{ fg }}\"\n{% include \".config/parts/_extra\" %}\n",
        )
        .unwrap();
        fs::write(templates.join(".config/parts/_extra"), "extra = {{ n }}\n").unwrap();
        fs::write(templates.join(".config/parts/top"), "top\n").unwrap();
        fs::write(root.join("vars.yaml"), "fg: \"#fff\"\nn: 7\n").unwrap();

        let engine = Thempl::new(ThemplOpts {
            templates_path: templates,
            dest_path: dest.clone(),
            var_set_path: None,
            variable_files: vec![root.join("vars.yaml").to_string_lossy().into_owned()],
            ignores_path: None,
        })
        .unwrap();

        let outcomes = engine.render_all();
        for outcome in &outcomes {
            if let Outcome::Err { entry, error } = outcome {
                panic!("{}: {error}", entry.name);
            }
        }
        let zathura = outcomes
            .iter()
            .find_map(|o| match o {
                Outcome::Ok(r) if r.entry.name == ".config/zathura/zathurarc" => Some(r),
                _ => None,
            })
            .expect("dotfile template rendered");
        assert_eq!(zathura.content, "set default-fg \"#fff\"\nextra = 7\n\n");
        assert_eq!(
            zathura.entry.dest_path,
            dest.join(".config/zathura/zathurarc")
        );
        assert!(outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Ok(r) if r.entry.name == ".config/parts/top")));

        // The custom loader still rejects path traversal and absolute paths.
        assert!(engine.env.get_template("../vars.yaml").is_err());
        assert!(engine.env.get_template("/etc/hostname").is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn renders_variables_includes_and_writes() {
        let root = temp_dir("render");
        let templates = root.join("templates");
        let dest = root.join("dest");
        fs::create_dir_all(templates.join("parts")).unwrap();
        fs::create_dir_all(&dest).unwrap();

        fs::write(
            root.join("vars.yaml"),
            "name: thempl\ncolor: \"#ff0000\"\nprimary: \"{{ color }}\"\n",
        )
        .unwrap();
        fs::write(
            templates.join("main.conf"),
            "{% include \"parts/part.j2\" %}{{ name | upper }} {{ primary }} {{ color }}\n",
        )
        .unwrap();
        fs::write(templates.join("parts/part.j2"), "# header\n").unwrap();

        let mut thempl = Thempl::new(ThemplOpts {
            templates_path: templates,
            dest_path: dest.clone(),
            var_set_path: None,
            variable_files: vec![root.join("vars.yaml").to_string_lossy().into_owned()],
            ignores_path: None,
        })
        .unwrap();
        assert!(thempl.warnings.is_empty(), "warnings: {:?}", thempl.warnings);

        let outcomes = thempl.render_all();
        assert_eq!(outcomes.len(), 2);
        let main = outcomes
            .iter()
            .find_map(|o| match o {
                Outcome::Ok(r) if r.entry.name == "main.conf" => Some(r),
                _ => None,
            })
            .expect("main.conf rendered");
        assert_eq!(main.content, "# header\nTHEMPL #ff0000 #ff0000\n");

        let messages = render_and_write_messages(&thempl, &outcomes);
        assert!(messages.iter().all(|(ok, _)| *ok), "messages: {messages:?}");
        assert_eq!(
            fs::read_to_string(dest.join("main.conf")).unwrap(),
            "# header\nTHEMPL #ff0000 #ff0000\n"
        );
        assert_eq!(
            fs::read_to_string(dest.join("parts/part.j2")).unwrap(),
            "# header\n"
        );

        // Re-rendering an unchanged tree reports every template as unchanged.
        let reoutcomes = thempl.render_all();
        assert!(reoutcomes
            .iter()
            .all(|o| o.status() == TemplateStatus::Unchanged));

        // Editing a variable file and refreshing picks up the new value.
        fs::write(
            root.join("vars.yaml"),
            "name: updated\ncolor: \"#00ff00\"\nprimary: \"{{ color }}\"\n",
        )
        .unwrap();
        thempl.refresh().unwrap();
        let updated = thempl.render_all();
        let main = updated
            .iter()
            .find_map(|o| match o {
                Outcome::Ok(r) if r.entry.name == "main.conf" => Some(r),
                _ => None,
            })
            .unwrap();
        assert_eq!(main.content, "# header\nUPDATED #00ff00 #00ff00\n");

        let _ = fs::remove_dir_all(&root);
    }
}

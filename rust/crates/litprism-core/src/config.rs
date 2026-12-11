//! Configuration loading, fail-fast invariants validation, and safe YAML patching.
//!
//! Mirrors `src/litprism/config.py` and `src/litprism/invariants.py::check_config`:
//! - Never writes `llm.api_key` to config YAML.
//! - Never mutates `config/config.example.yaml` (redirects to writable `APP_ROOT/config/config.yaml`).
//! - Validates BEFORE writing to disk (atomic rename).

use crate::paths::Roots;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use thiserror::Error;

const KNOWN_CONTEXT_KEYS: &[&str] = &[
    "window_tokens",
    "step_tokens",
    "retain_tokens",
    "retain_ratio",
    "nudge_ratio",
    "emergency_ratio",
    "output_reserve_tokens",
    "overflow_retries",
    "summary_max_ratio",
    "recent_turns_protected",
    "cjk_chars_per_token",
    "latin_chars_per_token",
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("指定配置文件不存在或不是文件：{0}")]
    NotFound(String),
    #[error("配置文件解析失败：{0}")]
    Parse(String),
    #[error("{0}")]
    Validation(String),
    #[error("配置文件读写失败：{0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub name: String,
    pub data_dir: String,
    pub version: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            name: "文献棱镜 LitPrism".to_string(),
            data_dir: "./data".to_string(),
            version: "1.0.0".to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f64,
    pub max_tokens: i64,
    pub model_max_output_tokens: Option<i64>,
    pub model_window_tokens: Option<i64>,
    pub automatic_output: bool,
    pub timeout: i64,
    pub json_mode: bool,
    pub review_max_tokens: i64,
    pub cross_review_max_tokens: i64,
    pub review_read_timeout: i64,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "mock".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            temperature: 0.1,
            max_tokens: 4096,
            model_max_output_tokens: None,
            model_window_tokens: None,
            automatic_output: false,
            timeout: 120,
            json_mode: true,
            review_max_tokens: 4096,
            cross_review_max_tokens: 8192,
            review_read_timeout: 60,
        }
    }
}

impl LlmConfig {
    pub fn effective_base_url(&self) -> String {
        if self.provider == "deepseek" && !self.base_url.contains("deepseek") {
            return "https://api.deepseek.com/v1".to_string();
        }
        if self.provider == "ollama" && self.base_url.starts_with("https://api.openai") {
            return "http://localhost:11434/v1".to_string();
        }
        self.base_url.trim_end_matches('/').to_string()
    }

    pub fn effective_model(&self) -> String {
        if self.provider == "deepseek" && self.model == "gpt-4o-mini" {
            return "deepseek-chat".to_string();
        }
        if self.provider == "ollama" && self.model == "gpt-4o-mini" {
            return "qwen2.5:7b".to_string();
        }
        self.model.clone()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceConfig {
    pub enabled: bool,
    pub mailto: String,
    pub email: String,
    pub api_key: String,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mailto: String::new(),
            email: String::new(),
            api_key: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SourcesConfig {
    pub crossref: SourceConfig,
    pub openalex: SourceConfig,
    pub arxiv: SourceConfig,
    pub semantic_scholar: SourceConfig,
    pub unpaywall: SourceConfig,
    pub europepmc: SourceConfig,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            crossref: SourceConfig {
                enabled: true,
                mailto: "your_email@example.com".to_string(),
                ..Default::default()
            },
            openalex: SourceConfig {
                enabled: true,
                mailto: "your_email@example.com".to_string(),
                ..Default::default()
            },
            arxiv: SourceConfig::default(),
            semantic_scholar: SourceConfig {
                enabled: false,
                ..Default::default()
            },
            unpaywall: SourceConfig {
                enabled: false,
                ..Default::default()
            },
            europepmc: SourceConfig {
                enabled: false,
                ..Default::default()
            },
        }
    }
}

impl SourcesConfig {
    pub fn enabled_sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.crossref.enabled {
            out.push("crossref".to_string());
        }
        if self.openalex.enabled {
            out.push("openalex".to_string());
        }
        if self.arxiv.enabled {
            out.push("arxiv".to_string());
        }
        if self.semantic_scholar.enabled {
            out.push("semantic_scholar".to_string());
        }
        if self.unpaywall.enabled {
            out.push("unpaywall".to_string());
        }
        if self.europepmc.enabled {
            out.push("europepmc".to_string());
        }
        out
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VerificationConfig {
    pub verified_threshold: f64,
    pub likely_threshold: f64,
    pub require_year_match: bool,
    pub max_candidates: i64,
}

impl Default for VerificationConfig {
    fn default() -> Self {
        Self {
            verified_threshold: 0.92,
            likely_threshold: 0.82,
            require_year_match: false,
            max_candidates: 5,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RetrievalConfig {
    pub chunk_size: i64,
    pub chunk_overlap: i64,
    pub top_k: i64,
    pub min_score: f64,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            chunk_size: 900,
            chunk_overlap: 150,
            top_k: 8,
            min_score: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct QaConfig {
    pub strict_citation_check: bool,
    pub refuse_when_no_evidence: bool,
    pub evidence_anchor_trial: bool,
}

impl Default for QaConfig {
    fn default() -> Self {
        Self {
            strict_citation_check: true,
            refuse_when_no_evidence: true,
            evidence_anchor_trial: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RecommendConfig {
    pub default_limit: i64,
    pub strategies: Vec<String>,
    pub auto_import: bool,
}

impl Default for RecommendConfig {
    fn default() -> Self {
        Self {
            default_limit: 8,
            strategies: vec![
                "openalex_related".to_string(),
                "keyword".to_string(),
                "local".to_string(),
            ],
            auto_import: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportConfig {
    pub notes_dir: String,
    pub formats: Vec<String>,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            notes_dir: "./notes".to_string(),
            formats: vec!["markdown".to_string()],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    pub window_tokens: i64,
    pub step_tokens: i64,
    pub retain_tokens: Option<i64>,
    pub retain_ratio: Option<f64>,
    pub nudge_ratio: f64,
    pub emergency_ratio: f64,
    pub output_reserve_tokens: i64,
    pub overflow_retries: i64,
    pub summary_max_ratio: f64,
    pub recent_turns_protected: i64,
    pub cjk_chars_per_token: f64,
    pub latin_chars_per_token: f64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, JsonValue>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            window_tokens: 32000,
            step_tokens: 30000,
            retain_tokens: None,
            retain_ratio: None,
            nudge_ratio: 0.75,
            emergency_ratio: 0.95,
            output_reserve_tokens: 4096,
            overflow_retries: 1,
            summary_max_ratio: 0.6,
            recent_turns_protected: 5,
            cjk_chars_per_token: 1.5,
            latin_chars_per_token: 4.0,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub resident_token_budget: i64,
    pub resident_max_items: i64,
    pub allow_implicit: bool,
    pub retrieval_top_k: i64,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            resident_token_budget: 500,
            resident_max_items: 12,
            allow_implicit: false,
            retrieval_top_k: 5,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    pub enabled: bool,
    pub readonly: bool,
    pub server_id: String,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            readonly: true,
            server_id: "local".to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSearchConfig {
    pub provider: String,
    pub api_key_ref: String,
    pub searxng_url: String,
    pub max_results: i64,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            provider: "tavily".to_string(),
            api_key_ref: String::new(),
            searxng_url: "http://localhost:8888".to_string(),
            max_results: 5,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub app: AppConfig,
    pub llm: LlmConfig,
    pub sources: SourcesConfig,
    pub verification: VerificationConfig,
    pub retrieval: RetrievalConfig,
    pub qa: QaConfig,
    pub recommend: RecommendConfig,
    pub export: ExportConfig,
    pub context: ContextConfig,
    pub memory: MemoryConfig,
    pub mcp: McpConfig,
    pub websearch: WebSearchConfig,
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
    #[serde(default)]
    pub config_warnings: Vec<String>,
    #[serde(skip)]
    pub roots: Option<Roots>,
}

impl Config {
    pub fn app_root(&self) -> PathBuf {
        self.roots
            .as_ref()
            .map(|r| r.app_root.clone())
            .unwrap_or_else(|| Roots::detect().app_root)
    }

    pub fn data_path(&self) -> PathBuf {
        let p = PathBuf::from(&self.app.data_dir);
        if p.is_absolute() {
            p
        } else {
            self.app_root().join(p)
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_path().join("litprism.db")
    }

    pub fn cache_path(&self) -> PathBuf {
        self.data_path().join("cache")
    }

    pub fn notes_path(&self) -> PathBuf {
        let p = PathBuf::from(&self.export.notes_dir);
        if p.is_absolute() {
            p
        } else {
            self.data_path().join(p)
        }
    }

    pub fn attachments_path(&self) -> PathBuf {
        self.data_path().join("attachments")
    }

    pub fn ensure_dirs(&self) -> Result<(), ConfigError> {
        for d in [
            self.data_path(),
            self.cache_path(),
            self.notes_path(),
            self.attachments_path(),
        ] {
            fs::create_dir_all(d)?;
        }
        Ok(())
    }

    /// JSON view matching `config_to_dict()` (masks `llm.api_key` to `"***"`).
    pub fn to_public_json(&self) -> JsonValue {
        let mut val = serde_json::to_value(self).unwrap_or(JsonValue::Object(JsonMap::new()));
        if let Some(llm) = val.get_mut("llm").and_then(JsonValue::as_object_mut) {
            if llm
                .get("api_key")
                .and_then(JsonValue::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                llm.insert("api_key".to_string(), JsonValue::String("***".to_string()));
            }
        }
        val
    }
}

pub fn ensure_user_config(roots: &Roots) -> Option<PathBuf> {
    let user = roots.app_root.join("config").join("config.yaml");
    if user.is_file() {
        return Some(user);
    }
    let example = roots.example_config_path()?;
    if let Some(parent) = user.parent() {
        if fs::create_dir_all(parent).is_err() {
            return None;
        }
    }
    match fs::read_to_string(&example).and_then(|content| fs::write(&user, content)) {
        Ok(()) => Some(user),
        Err(_) => None,
    }
}

pub fn validate_config(cfg: &mut Config) -> Result<(), ConfigError> {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    if cfg.context.retain_tokens.is_some() && cfg.context.retain_ratio.is_some() {
        errors.push(
            "retain_tokens 与 retain_ratio 互斥，不能同时指定。请二选一：按绝对 token 数或按窗口比例。"
                .to_string(),
        );
    }
    if cfg.context.window_tokens <= 0 {
        errors.push(format!(
            "window_tokens 必须为正，收到 {}。",
            cfg.context.window_tokens
        ));
    } else {
        let budget = cfg.context.window_tokens - cfg.context.output_reserve_tokens;
        if budget <= 0 {
            errors.push(format!(
                "预算算式 W - O <= 0：window={} - output_reserve={} = {}。",
                cfg.context.window_tokens, cfg.context.output_reserve_tokens, budget
            ));
        }
    }
    if let Some(rt) = cfg.context.retain_tokens {
        if rt >= cfg.context.step_tokens {
            errors.push(format!(
                "retain_tokens（{rt}）≥ step_tokens（{}）。",
                cfg.context.step_tokens
            ));
        }
    }
    if let Some(rr) = cfg.context.retain_ratio {
        if rr >= cfg.context.nudge_ratio {
            errors.push(format!(
                "retain_ratio（{rr}）≥ nudge_ratio（{}）。",
                cfg.context.nudge_ratio
            ));
        }
    }
    if cfg.context.overflow_retries <= 0 {
        errors.push(format!(
            "overflow_retries 必须为正，收到 {}。",
            cfg.context.overflow_retries
        ));
    }
    if cfg.context.step_tokens <= 0 {
        errors.push(format!(
            "step_tokens 必须为正，收到 {}。",
            cfg.context.step_tokens
        ));
    }
    if !(cfg.context.nudge_ratio > 0.0
        && cfg.context.nudge_ratio < cfg.context.emergency_ratio
        && cfg.context.emergency_ratio <= 1.0)
    {
        warnings.push(format!(
            "比例区间不合理：nudge={}, emergency={}。要求 0 < nudge < emergency <= 1。",
            cfg.context.nudge_ratio, cfg.context.emergency_ratio
        ));
    }

    let known: BTreeSet<&str> = KNOWN_CONTEXT_KEYS.iter().copied().collect();
    for key in cfg.context.extra.keys() {
        if !known.contains(key.as_str()) {
            warnings.push(format!("未知配置键 '{key}'，已忽略。"));
        }
    }

    cfg.config_warnings = warnings;
    if !errors.is_empty() {
        return Err(ConfigError::Validation(format!(
            "上下文管理配置不合法：\n  {}",
            errors.join("\n  ")
        )));
    }
    if cfg.llm.max_tokens <= 0 || cfg.context.output_reserve_tokens <= 0 {
        return Err(ConfigError::Validation("最大输出和输出预留必须为正。".into()));
    }
    for (name, val) in [
        ("timeout", cfg.llm.timeout),
        ("review_max_tokens", cfg.llm.review_max_tokens),
        ("cross_review_max_tokens", cfg.llm.cross_review_max_tokens),
        ("review_read_timeout", cfg.llm.review_read_timeout),
    ] {
        if val <= 0 {
            return Err(ConfigError::Validation(format!("llm.{name} 必须为正整数。")));
        }
    }
    for (name, val) in [
        ("model_max_output_tokens", cfg.llm.model_max_output_tokens),
        ("model_window_tokens", cfg.llm.model_window_tokens),
    ] {
        if let Some(v) = val {
            if v <= 0 {
                return Err(ConfigError::Validation(format!(
                    "llm.{name} 必须为空或正整数。"
                )));
            }
        }
    }
    if !(1..=50).contains(&cfg.retrieval.top_k) {
        return Err(ConfigError::Validation("返回片段数必须在 1–50 之间。".into()));
    }
    if cfg.memory.resident_token_budget <= 0 {
        return Err(ConfigError::Validation(format!(
            "memory.resident_token_budget 必须为正，收到 {}。",
            cfg.memory.resident_token_budget
        )));
    }
    Ok(())
}

fn apply_env(cfg: &mut Config) {
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(v) = get("LITPRISM_BASE_URL") {
        cfg.llm.base_url = v;
    }
    if let Some(v) = get("LITPRISM_API_KEY") {
        cfg.llm.api_key = v;
    }
    if let Some(v) = get("LITPRISM_MODEL") {
        cfg.llm.model = v;
    }
    if let Some(v) = get("LITPRISM_PROVIDER") {
        cfg.llm.provider = v;
    }
    if let Some(v) = get("LITPRISM_DATA_DIR") {
        cfg.app.data_dir = v;
    }
    if let Some(v) = get("LITPRISM_MAILTO") {
        cfg.sources.crossref.mailto = v.clone();
        cfg.sources.openalex.mailto = v;
    }
    if let Some(v) = get("S2_API_KEY") {
        cfg.sources.semantic_scholar.api_key = v;
        cfg.sources.semantic_scholar.enabled = true;
    }

    if cfg.llm.api_key.is_empty() {
        for (var, provider, url, model) in [
            ("OPENAI_API_KEY", "openai", "https://api.openai.com/v1", None),
            (
                "DEEPSEEK_API_KEY",
                "deepseek",
                "https://api.deepseek.com/v1",
                Some("deepseek-chat"),
            ),
            (
                "DASHSCOPE_API_KEY",
                "openai",
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                Some("qwen-plus"),
            ),
            (
                "MOONSHOT_API_KEY",
                "openai",
                "https://api.moonshot.cn/v1",
                Some("moonshot-v1-8k"),
            ),
            (
                "ZHIPU_API_KEY",
                "openai",
                "https://open.bigmodel.cn/api/paas/v4",
                Some("glm-4-flash"),
            ),
        ] {
            if let Some(key) = get(var) {
                cfg.llm.provider = provider.to_string();
                cfg.llm.api_key = key;
                cfg.llm.base_url = url.to_string();
                if let Some(m) = model {
                    cfg.llm.model = m.to_string();
                }
                break;
            }
        }
    }
}

pub fn load_config(explicit_path: Option<&Path>, roots: Option<Roots>) -> Result<Config, ConfigError> {
    let roots = roots.unwrap_or_else(Roots::detect);
    let env_cfg = std::env::var_os("LITPRISM_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let requested = explicit_path
        .map(Path::to_path_buf)
        .or_else(|| env_cfg.clone());
    if let Some(ref req) = requested {
        if !req.is_file() {
            return Err(ConfigError::NotFound(req.display().to_string()));
        }
    } else {
        let _ = ensure_user_config(&roots);
    }

    let mut candidates = Vec::new();
    if let Some(ref req) = requested {
        candidates.push(req.clone());
    }
    candidates.push(roots.app_root.join("config").join("config.yaml"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("config").join("config.yaml"));
    }
    if let Some(ex) = roots.example_config_path() {
        candidates.push(ex);
    }

    let mut used: Option<PathBuf> = None;
    let mut cfg = Config::default();
    for cand in candidates {
        if cand.is_file() {
            let content = fs::read_to_string(&cand)?;
            let parsed: Config = if content.trim().is_empty() {
                Config::default()
            } else {
                serde_yaml::from_str(&content).map_err(|e| ConfigError::Parse(e.to_string()))?
            };
            cfg = parsed;
            used = Some(cand);
            break;
        }
    }

    apply_env(&mut cfg);
    cfg.config_path = used;
    cfg.roots = Some(roots);
    cfg.ensure_dirs()?;
    validate_config(&mut cfg)?;
    Ok(cfg)
}

fn deep_merge(base: &mut JsonMap<String, JsonValue>, patch: &JsonMap<String, JsonValue>) {
    for (k, v) in patch {
        match (base.get_mut(k), v) {
            (Some(JsonValue::Object(b_obj)), JsonValue::Object(p_obj)) => {
                deep_merge(b_obj, p_obj);
            }
            _ => {
                base.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Deep-merge `patch` into YAML config, rejecting `llm.api_key`, redirecting away
/// from read-only `config.example.yaml`, validating BEFORE atomic disk write.
pub fn patch_config(
    target_path: &Path,
    patch: &JsonValue,
    roots: &Roots,
) -> Result<JsonValue, ConfigError> {
    let Some(patch_obj) = patch.as_object() else {
        return Err(ConfigError::Validation("配置补丁必须是 JSON 对象。".into()));
    };

    if patch_obj
        .get("llm")
        .and_then(JsonValue::as_object)
        .map(|llm| llm.contains_key("api_key"))
        .unwrap_or(false)
    {
        return Err(ConfigError::Validation(
            "API Key 不写入配置文件。请在「设置 → 模型」里通过提供商配置写入，它会被加密存入本地密钥库。"
                .into(),
        ));
    }

    let mut dest = target_path.to_path_buf();
    if let Some(example) = roots.example_config_path() {
        let same = match (fs::canonicalize(&dest), fs::canonicalize(&example)) {
            (Ok(a), Ok(b)) => a == b,
            _ => dest == example,
        };
        if same {
            if let Some(user) = ensure_user_config(roots) {
                dest = user;
            }
        }
    }

    let mut raw_map: JsonMap<String, JsonValue> = if dest.is_file() {
        let txt = fs::read_to_string(&dest)?;
        let val: JsonValue = serde_yaml::from_str(&txt).unwrap_or(JsonValue::Object(JsonMap::new()));
        val.as_object().cloned().unwrap_or_default()
    } else {
        JsonMap::new()
    };

    deep_merge(&mut raw_map, patch_obj);
    let merged_val = JsonValue::Object(raw_map);

    // Validate merged content BEFORE writing to disk.
    let mut probe: Config = serde_json::from_value(merged_val.clone())
        .map_err(|e| ConfigError::Validation(format!("配置类型错误：{e}")))?;
    validate_config(&mut probe)?;

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let yaml_out =
        serde_yaml::to_string(&merged_val).map_err(|e| ConfigError::Parse(e.to_string()))?;
    let tmp = dest.with_extension("yaml.tmp");
    fs::write(&tmp, yaml_out)?;
    fs::rename(&tmp, &dest)?;
    Ok(merged_val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn test_roots(tmp: &TempDir) -> Roots {
        let bundle = tmp.path().join("bundle");
        let app = tmp.path().join("app");
        fs::create_dir_all(bundle.join("config")).unwrap();
        fs::write(
            bundle.join("config").join("config.example.yaml"),
            "app:\n  name: TestApp\n  data_dir: ./data\nretrieval:\n  top_k: 8\n",
        )
        .unwrap();
        Roots {
            bundle_root: bundle,
            app_root: app,
        }
    }

    #[test]
    fn test_patch_rejects_api_key_and_preserves_example() {
        let tmp = TempDir::new().unwrap();
        let roots = test_roots(&tmp);
        let example = roots.example_config_path().unwrap();

        let err = patch_config(&example, &json!({"llm": {"api_key": "sk-secret"}}), &roots)
            .unwrap_err();
        assert!(err.to_string().contains("API Key 不写入配置文件"));

        patch_config(&example, &json!({"retrieval": {"top_k": 12}}), &roots).unwrap();
        // Example remains untouched; user config received the update.
        let example_txt = fs::read_to_string(&example).unwrap();
        assert!(example_txt.contains("top_k: 8"));
        let user_txt = fs::read_to_string(roots.app_root.join("config/config.yaml")).unwrap();
        assert!(user_txt.contains("top_k: 12"));
    }

    #[test]
    fn test_invariants_reject_invalid_context_and_top_k() {
        let mut cfg = Config::default();
        cfg.context.retain_tokens = Some(1000);
        cfg.context.retain_ratio = Some(0.2);
        assert!(validate_config(&mut cfg).is_err());

        let mut cfg2 = Config::default();
        cfg2.retrieval.top_k = 99;
        assert!(validate_config(&mut cfg2).is_err());

        let mut cfg3 = Config::default();
        cfg3.context
            .extra
            .insert("unknown_future_knob".to_string(), json!(42));
        validate_config(&mut cfg3).unwrap();
        assert_eq!(cfg3.config_warnings.len(), 1);
    }
}

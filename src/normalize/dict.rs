//! 院内检验项目字典（任务 10；别名 / 单位 / 区间归并的共同底座）。
//!
//! - **配置加载**：`CONSULT_LAB_DICT` 环境变量指向院内字典 JSON（随配置加载，
//!   表外一律拒识不猜）；未配置时用内置替身字典并在 notices 留痕；
//! - **字典版本**随配置加载，结论里记录所用表版本（可回溯）；
//! - 内置替身与 `scripts/make_samples.py` 的字典池同构（脱敏：项目名/编码均为
//!   院内口径示例，不含真实收费编码）。

use std::path::Path;

/// 字典环境变量位。
pub const ENV_LAB_DICT: &str = "CONSULT_LAB_DICT";

/// 一条字典条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabDictEntry {
    /// 院内字典键（归并目标键，如 `LAB-CREA-01`）
    pub key: String,
    /// 标准名称（如「血清肌酐」）
    pub name: String,
    /// 检测方法（同名不同项的判别依据之一：酶法 / 速率法 …）
    pub method: Option<String>,
    /// 样本类型（判别依据之二：血清 / 血浆 / 尿液 …）
    pub sample_type: Option<String>,
    /// 别名列表（基层材料里的各种写法）
    pub aliases: Vec<String>,
    /// 单位（归一目标单位码；任务 25 的单位语义归一引用）
    pub unit: Option<String>,
    /// 项目类别（任务 26 换算的方向与量纲校验：如「生化」/「免疫」；
    /// 类别不匹配的换算走拒识分支，不擅自改数）
    pub category: Option<String>,
}

/// 检验项目字典（带版本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabDict {
    /// 字典版本（配置加载或内置替身；结论里记录所用表版本）
    pub version: String,
    /// 条目
    pub entries: Vec<LabDictEntry>,
    /// 是否内置替身（true = 未配置院内字典，正式接入前标「内置替身」）
    pub builtin: bool,
}

impl LabDict {
    /// 内置替身字典（与样本工厂的字典池同构；断网 / 未配置时的降级落点）。
    pub fn builtin() -> Self {
        Self {
            version: "builtin-2026.12".to_string(),
            builtin: true,
            entries: vec![
                e("LAB-CREA-01", "血清肌酐", Some("酶法"), Some("血清"), &["肌酐", "CREA", "SCr", "血清肌酐(酶法)", "CREA-ENZ"], "umol/L", Some("生化")),
                e("LAB-CREA-02", "血清肌酐", Some("速率法"), Some("血清"), &["肌酐", "血清肌酐(速率法)", "CREA-RATE"], "umol/L", Some("生化")),
                e("LAB-ALT-01", "谷丙转氨酶", Some("速率法"), Some("血清"), &["ALT", "丙氨酸氨基转移酶", "谷内转氨酶", "GPT"], "U/L", Some("生化")),
                e("LAB-AST-01", "谷草转氨酶", Some("速率法"), Some("血清"), &["AST", "天门冬氨酸氨基转移酶", "谷胱转氨酶", "GOT"], "U/L", Some("生化")),
                e("LAB-CK-01", "肌酸激酶", None, Some("血清"), &["CK", "磷酸肌酸激酶", "肌酸磷酸激酶"], "U/L", Some("生化")),
                e("LAB-GLU-01", "空腹血糖", None, Some("血清"), &["血糖", "空腹血糖测定", "GLU", "FPG"], "mmol/L", Some("生化")),
                e("LAB-HBA1C-01", "糖化血红蛋白", None, Some("全血"), &["HBA1C", "糖化血红蛋白测定", "HbA1c"], "%", Some("免疫")),
                e("LAB-LDL-01", "低密度脂蛋白胆固醇", None, Some("血清"), &["LDL", "低密度脂蛋白", "LDL-C"], "mmol/L", Some("生化")),
                e("LAB-UA-01", "尿酸", None, Some("血清"), &["UA", "血尿酸"], "umol/L", Some("生化")),
                e("LAB-TSH-01", "促甲状腺激素", None, Some("血清"), &["TSH", "促甲状腺素"], "mIU/L", Some("免疫")),
            ],
        }
    }

    /// 从配置加载：`path` 有值 → 读 JSON 字典；否则内置替身（notices 留痕）。
    ///
    /// JSON 形状：`{"version": "...", "entries": [{"key","name","method","sample_type","aliases","unit"}]}`
    pub fn load(path: Option<&str>) -> Result<(Self, Vec<String>), String> {
        let mut notices = Vec::new();
        match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => {
                let dict = Self::load_json(Path::new(p))?;
                notices.push(format!(
                    "院内检验项目字典已加载：{p}（版本 {}）",
                    dict.version
                ));
                Ok((dict, notices))
            }
            None => {
                notices.push(format!(
                    "未配置 {ENV_LAB_DICT}（院内检验项目字典 JSON）——使用内置替身字典（版本 {}）；正式接入前字典外项目一律拒识不猜",
                    Self::builtin().version
                ));
                Ok((Self::builtin(), notices))
            }
        }
    }

    fn load_json(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取字典 {} 失败：{e}", path.display()))?;
        #[derive(serde::Deserialize)]
        struct DictFile {
            version: String,
            entries: Vec<EntryFile>,
        }
        #[derive(serde::Deserialize)]
        struct EntryFile {
            key: String,
            name: String,
            #[serde(default)]
            method: Option<String>,
            #[serde(default)]
            sample_type: Option<String>,
            #[serde(default)]
            aliases: Vec<String>,
            #[serde(default)]
            unit: Option<String>,
            #[serde(default)]
            category: Option<String>,
        }
        let f: DictFile =
            serde_json::from_str(&text).map_err(|e| format!("字典 {} 不合契约：{e}", path.display()))?;
        Ok(Self {
            version: f.version,
            builtin: false,
            entries: f
                .entries
                .into_iter()
                .map(|e| LabDictEntry {
                    key: e.key,
                    name: e.name,
                    method: e.method,
                    sample_type: e.sample_type,
                    aliases: e.aliases,
                    unit: e.unit,
                    category: e.category,
                })
                .collect(),
        })
    }

    /// 按标准名或别名（归一后）查条目；返回全部命中（同名不同项会有多命中）。
    pub fn match_normalized(&self, normalized: &str) -> Vec<&LabDictEntry> {
        self.entries
            .iter()
            .filter(|e| {
                let name_hit = crate::normalize::alias::normalize_name(&e.name) == normalized;
                let alias_hit = e
                    .aliases
                    .iter()
                    .any(|a| crate::normalize::alias::normalize_name(a) == normalized);
                name_hit || alias_hit
            })
            .collect()
    }
}

fn e(
    key: &str,
    name: &str,
    method: Option<&str>,
    sample_type: Option<&str>,
    aliases: &[&str],
    unit: &str,
    category: Option<&str>,
) -> LabDictEntry {
    LabDictEntry {
        key: key.to_string(),
        name: name.to_string(),
        method: method.map(|s| s.to_string()),
        sample_type: sample_type.map(|s| s.to_string()),
        aliases: aliases.iter().map(|s| s.to_string()).collect(),
        unit: Some(unit.to_string()),
        category: category.map(|s| s.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_dict_has_version_and_entries() {
        let dict = LabDict::builtin();
        assert!(!dict.version.is_empty());
        assert!(dict.builtin);
        assert!(dict.entries.len() >= 10);
        // 同名不同项的消歧底座：血清肌酐有酶法/速率法两条
        let crea: Vec<&LabDictEntry> = dict
            .entries
            .iter()
            .filter(|e| e.name == "血清肌酐")
            .collect();
        assert_eq!(crea.len(), 2);
        assert!(crea.iter().all(|e| e.method.is_some()));
    }

    #[test]
    fn load_without_config_falls_back_to_builtin_with_notice() {
        let (dict, notices) = LabDict::load(None).unwrap();
        assert!(dict.builtin);
        assert!(notices.iter().any(|n| n.contains("内置替身")));
        assert!(notices.iter().any(|n| n.contains(ENV_LAB_DICT)));
    }

    #[test]
    fn load_from_config_json() {
        let dir = std::env::temp_dir().join("consult-dict-test");
        std::fs::create_dir_all(&dir).ok();
        let p = dir.join("dict.json");
        std::fs::write(
            &p,
            r#"{"version":"test-1.0","entries":[{"key":"K1","name":"测试项目","method":"酶法","sample_type":"血清","aliases":["测项","TEST-1"],"unit":"U/L"}]}"#,
        )
        .unwrap();
        let (dict, notices) = LabDict::load(Some(p.to_str().unwrap())).unwrap();
        assert_eq!(dict.version, "test-1.0");
        assert!(!dict.builtin);
        assert_eq!(dict.entries.len(), 1);
        assert!(notices.iter().any(|n| n.contains("test-1.0")));
        // 坏 JSON → 显式报错不静默兜底
        std::fs::write(&p, b"{not json").unwrap();
        assert!(LabDict::load(Some(p.to_str().unwrap())).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}

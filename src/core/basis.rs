//! 依据条款载体：每条判定「依据哪一条、原文怎么写的」的唯一出处。
//!
//! 本产品与「凭经验说材料不全」的根本差别：**每条缺项判定必须能点开依据** ——
//! 文号 + 条款号 + 原文那一句。没有依据的判定不得进缺项清单。
//!
//! ## 语料来源（改依据必须同步改这里，并在 progress.txt 留痕）
//!
//! | 文号 | 文件 | 来源 |
//! |---|---|---|
//! | 国卫医发〔2018〕25号 | 《远程医疗服务管理规范（试行）》 | 外部官方文件（中国政府网公报；原文经政府网站镜像核验，见 progress.txt Task 4 记录） |
//! | 国卫医发〔2018〕8号 | 《医疗质量安全核心制度要点》三、会诊制度 | `domain/corpus/records/core_systems_18_医疗质量安全核心制度要点18项全文.txt` 第 49–53 行 |
//! | 医保发〔2019〕55号 | 医保信息业务编码规则和方法（附件） | `domain/dictionaries/医保编码规则_ICD与药品.md`（code.nhsa.gov.cn 官方发布） |
//!
//! R9（单位换算）与 R10（参考区间归一）**无国家规范依据**：依据登记为
//! 「院内字典 · 经验推断」，进待确认清单（`pending_basis`，任务 17 落地），
//! 不伪装成硬规则。

/// 一条依据条款。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasisRef {
    /// 依据文件（含文号）
    pub doc: &'static str,
    /// 依据条款号
    pub clause: &'static str,
    /// 条款原文那一句
    pub quote: &'static str,
}

impl BasisRef {
    /// 转成判定条目用的 owned 三字段（`Verdict` 用）。
    pub fn owned(&self) -> (String, String, String) {
        (
            self.doc.to_string(),
            self.clause.to_string(),
            self.quote.to_string(),
        )
    }
}

// ---------------------------------------------------------------- 文号常量

/// 国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》。
pub const DOC_25: &str = "国卫医发〔2018〕25号《远程医疗服务管理规范（试行）》";
/// 国卫医发〔2018〕8号《医疗质量安全核心制度要点》。
pub const DOC_8: &str = "国卫医发〔2018〕8号《医疗质量安全核心制度要点》";
/// 医保发〔2019〕55号（疾病诊断与手术操作编码规则）。
pub const DOC_55: &str = "医保发〔2019〕55号《医疗保障定点医疗机构等信息业务编码规则和方法》附件";
/// 25号文 (三)(五) 资料采集所参照的原卫生部规范。
pub const DOC_REF_15_18: &str =
    "原卫生部《远程医疗管理规范（试行）》第十五至十八条（经 25号文 (三)(五) 参照）";

// ---------------------------------------------------------------- R1 五要素（25号 (三) 步骤 1）

/// 25号文 (三)远程会诊 步骤 1「发出邀请」条款号。
pub const CLAUSE_25_STEP1: &str = "(三)远程会诊 步骤 1「发出邀请」";
/// 步骤 1 原文（经政府网站镜像核验；与任务 1 竖切产物同口径）。
pub const QUOTE_25_STEP1: &str =
    "邀请至少应当包括邀请事由、目的、时间安排、患者相关病历摘要、拟邀请医师的专业和技术职务任职资格";
/// R1 依据。
pub const R1_BASIS: BasisRef = BasisRef {
    doc: DOC_25,
    clause: CLAUSE_25_STEP1,
    quote: QUOTE_25_STEP1,
};

// ---------------------------------------------------------------- R2 决定与理由（25号 (三) 步骤 2）

/// 25号文 (三)远程会诊 步骤 2「接受邀请」条款号。
pub const CLAUSE_25_STEP2: &str = "(三)远程会诊 步骤 2「接受邀请」";
/// 步骤 2 原文。
pub const QUOTE_25_STEP2: &str =
    "受邀方接到邀请方或第三方平台发出的远程医疗服务邀请后，要及时作出是否接受邀请的决定。接受邀请的，须告知邀请方，并做好相关准备工作；不接受邀请的，及时告知邀请方并说明理由";
/// R2 依据。
pub const R2_BASIS: BasisRef = BasisRef {
    doc: DOC_25,
    clause: CLAUSE_25_STEP2,
    quote: QUOTE_25_STEP2,
};

// ---------------------------------------------------------------- R3 签名与报告（25号 (三) 步骤 3）

/// 25号文 (三)远程会诊 步骤 3「实施服务」条款号。
pub const CLAUSE_25_STEP3: &str = "(三)远程会诊 步骤 3「实施服务」";
/// 步骤 3 原文。
pub const QUOTE_25_STEP3: &str =
    "受邀方应当认真负责地安排具备相应资质和技术能力的医务人员，按照相关法律、法规和诊疗规范的要求，提供远程医疗服务，及时将诊疗意见告知邀请方，并出具由相关医师签名的诊疗意见报告";
/// R3 依据。
pub const R3_BASIS: BasisRef = BasisRef {
    doc: DOC_25,
    clause: CLAUSE_25_STEP3,
    quote: QUOTE_25_STEP3,
};

// ---------------------------------------------------------------- R4 资料三元组（25号 (三)(五)）

/// 25号文 (三)(五) 资料采集条款号。
pub const CLAUSE_25_MATERIAL: &str =
    "(三)(五) 资料采集（参照原卫生部《远程医疗管理规范（试行）》第十五至十八条）";
/// 资料采集原文。
pub const QUOTE_25_MATERIAL: &str =
    "检查/检验资料应标明提供服务的医疗机构、检查检验时间及号码";
/// R4 依据。
pub const R4_BASIS: BasisRef = BasisRef {
    doc: DOC_25,
    clause: CLAUSE_25_MATERIAL,
    quote: QUOTE_25_MATERIAL,
};

// ---------------------------------------------------------------- R5 编码三层（医保发〔2019〕55号 附件）

/// 55号文附件 §5 应用要点条款号。
pub const CLAUSE_55_S5: &str = "附件 §5 应用要点（编码三层校验：结构 / 字典 / 业务）";
/// 结构层原文（ICD-10 医保版 6 位结构）。
pub const QUOTE_55_STRUCTURE: &str =
    "疾病诊断编码（ICD-10 医保版）为 6 位结构：第 1-3 位类目（1 位大写英文字母 + 2 位阿拉伯数字）、第 4 位亚目、第 5-6 位延拓的区分码；22 个章节（A00-Z99 结构 + 特殊目的章 U 章）";
/// 校验层次原文。
pub const QUOTE_55_LAYERS: &str =
    "编码校验的第一层是结构校验（位数、字符集、章节归属），第二层是字典映射校验（编码存在于官方字典库），第三层是业务校验（性别与诊断匹配、年龄限定、诊断与操作匹配）";
/// R5 依据（结构层）。
pub const R5_BASIS: BasisRef = BasisRef {
    doc: DOC_55,
    clause: CLAUSE_55_S5,
    quote: QUOTE_55_LAYERS,
};

// ---------------------------------------------------------------- R6 统一会诊单格式（8号 三、会诊制度（二）3）

/// 8号文 三、会诊制度（二）基本要求 3 条款号。
pub const CLAUSE_8_FORM: &str = "三、会诊制度（二）基本要求 3";
/// 基本要求 3 原文（domain 语料第 51 行）。
pub const QUOTE_8_FORM: &str =
    "医疗机构应当统一会诊单格式及填写规范，明确各类会诊的具体流程";
/// R6 依据。
pub const R6_BASIS: BasisRef = BasisRef {
    doc: DOC_8,
    clause: CLAUSE_8_FORM,
    quote: QUOTE_8_FORM,
};

// ---------------------------------------------------------------- R7 机构外准入（8号（二）5 + 25号 (三)(一)(二)）

/// 8号文 三、会诊制度（二）基本要求 5 条款号。
pub const CLAUSE_8_OUTSIDE: &str = "三、会诊制度（二）基本要求 5";
/// 基本要求 5 原文（domain 语料第 53 行）。
pub const QUOTE_8_OUTSIDE: &str =
    "前往或邀请机构外会诊，应当严格遵照国家有关规定执行";
/// R7 依据（主条款 = 8号（二）5，关联 25号 (三)(一) 合作协议与 (二) 知情同意）。
pub const R7_BASIS: BasisRef = BasisRef {
    doc: DOC_8,
    clause: CLAUSE_8_OUTSIDE,
    quote: QUOTE_8_OUTSIDE,
};
/// R7 关联依据：25号文 (三)(一) 签订合作协议 原文。
pub const QUOTE_25_AGREEMENT: &str =
    "医疗机构间直接或通过第三方平台开展远程医疗服务的，要签订远程医疗合作协议，约定合作目的、合作条件、合作内容、远程医疗流程、各方责任权利义务、医疗损害风险和责任分担等事项";
/// R7 关联依据：25号文 (三)(二) 知情同意 原文。
pub const QUOTE_25_CONSENT: &str =
    "邀请方应当根据患者的病情和意愿组织远程医疗服务，并向患者说明远程医疗服务内容、费用等情况，征得患者书面同意，签署远程医疗服务知情同意书";

// ---------------------------------------------------------------- R8 时限阈值（8号（二）2 · 机构内/机构外纠偏）

/// 8号文 三、会诊制度（二）基本要求 2 条款号。
pub const CLAUSE_8_DEADLINE: &str = "三、会诊制度（二）基本要求 2";
/// 基本要求 2 原文（domain 语料第 50 行）。**注意**：原文限定「机构内」。
pub const QUOTE_8_DEADLINE: &str =
    "按病情紧急程度，会诊分为急会诊和普通会诊。机构内急会诊应当在会诊请求发出后10分钟内到位，普通会诊应当在会诊发出后24小时内完成";
/// 口径纠偏说明：该条限定机构内，机构外阈值取自地方细则并显式标注口径来源（任务 40 落地）。
pub const R8_CALIBER_NOTE: &str = "口径纠偏：25号/8号文时限条款限定「机构内」急会诊与普通会诊，机构外会诊时限阈值取自地方细则，判定产物与界面必须显示所用口径来源（国家文件 / 地方细则 / 院内约定）";
/// R8 依据（条款载体；阈值本身配置化，见任务 40）。
pub const R8_BASIS: BasisRef = BasisRef {
    doc: DOC_8,
    clause: CLAUSE_8_DEADLINE,
    quote: QUOTE_8_DEADLINE,
};

// ---------------------------------------------------------------- R9 / R10（无国家规范依据 · 待确认）

/// R9 单位换算：无国家规范依据，依据登记为院内检验项目字典登记的换算关系。
pub const R9_BASIS_PLACEHOLDER: &str = "院内字典 · 经验推断（无国家规范依据）——进待确认清单，不伪装成硬规则";
/// R10 参考区间归一：无国家规范依据，依据登记为院内检验科维护的区间表。
pub const R10_BASIS_PLACEHOLDER: &str = "院内字典 · 经验推断（无国家规范依据）——进待确认清单，不伪装成硬规则";

// ---------------------------------------------------------------- 待确认清单

/// 一条「依据待确认」登记：规则 id / 缺哪条依据 / 影响哪些判定 / 谁来确认。
///
/// 纪律：**无国家规范依据的规则不得伪装成硬规则**——R9（单位换算）与
/// R10（参考区间归一）各进一条，口径由院内确认前，相关判定只进人工清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBasis {
    /// 规则编号
    pub rule_id: &'static str,
    /// 缺哪条依据
    pub missing: &'static str,
    /// 影响哪些判定
    pub affects: &'static str,
    /// 谁来确认
    pub confirmer: &'static str,
}

/// 待确认清单（任务 17 起生效；任务 40 / 26 / 28 引用）。
pub const PENDING_BASIS: &[PendingBasis] = &[
    PendingBasis {
        rule_id: "R9",
        missing: "单位换算关系无国家规范依据，现仅依据院内检验项目字典登记的换算配对与系数（任务 26 配置加载）",
        affects: "单位换算判定与换算留痕（unit_conversion_applied）；字典外单位一律拒识转人工（任务 27）",
        confirmer: "院内检验科（字典维护）+ 医保办（口径确认）",
    },
    PendingBasis {
        rule_id: "R10",
        missing: "参考区间表无国家规范依据，年龄/性别分组口径由院内检验科维护（任务 28 区间表加载）",
        affects: "参考区间归一与「分组未确认 · 待人工确认」标记；表外区间原样保留不猜",
        confirmer: "院内检验科",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_basis_carries_all_three_fields() {
        for basis in [
            &R1_BASIS,
            &R2_BASIS,
            &R3_BASIS,
            &R4_BASIS,
            &R5_BASIS,
            &R6_BASIS,
            &R7_BASIS,
            &R8_BASIS,
        ] {
            assert!(!basis.doc.is_empty());
            assert!(!basis.clause.is_empty());
            assert!(!basis.quote.is_empty(), "{} 的原文引用不得为空", basis.doc);
        }
    }

    #[test]
    fn doc_numbers_are_citable() {
        // 文号必须可在语料中定位：8号与55号有 domain 语料，25号为外部官方文件
        assert!(DOC_8.contains("国卫医发〔2018〕8号"));
        assert!(DOC_55.contains("医保发〔2019〕55号"));
        assert!(DOC_25.contains("国卫医发〔2018〕25号"));
    }

    #[test]
    fn r8_keeps_caliber_correction_note() {
        // 时限条款限定机构内 —— 纠偏说明必须随依据一起可见（任务 40 引用）
        assert!(R8_CALIBER_NOTE.contains("机构内"));
        assert!(R8_CALIBER_NOTE.contains("地方细则"));
    }

    #[test]
    fn owned_roundtrip() {
        let (doc, clause, quote) = R1_BASIS.owned();
        assert_eq!(doc, R1_BASIS.doc);
        assert_eq!(clause, R1_BASIS.clause);
        assert_eq!(quote, R1_BASIS.quote);
    }
}

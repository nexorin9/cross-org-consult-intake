//! 归并层（任务 10–34）：跨机构材料语义归并与口径对齐。
//!
//! 模块划分：
//! - [`dict`] —— 院内检验项目字典（配置加载 + 内置替身；别名 / 单位 / 区间的共同底座）
//! - [`alias`] —— 检验项目别名识别 + 同名不同项消歧（字典枚举不完的部分交给模型）

pub mod alias;
pub mod coding;
pub mod dict;
pub mod narrative;
pub mod ref_range;
pub mod service_match;
pub mod stability;
pub mod triple;
pub mod units;
//! wake_transform_ecma_env — ECMAScript 目标环境与转换计划。
//!
//! Browserslist 的查询和配置发现属于边缘层；本 crate 只接收稳定、已排序的浏览器目标，
//! 再把它们编译成与具体 pass 对应的 [`FeatureSet`]。这样编译核心不依赖 browserslist
//! 数据库，目标集合和兼容矩阵版本也可直接进入缓存键。

mod es2020;
mod es2021;
mod es2022;
mod es2024;
mod es2025;
mod es2026;
mod helpers;
mod regex;
mod runtime;

pub use wake_browserslist::{
    BrowserTarget, COMPAT_DATA_VERSION, EcmaFeature, FeatureSet, MODERN_BROWSER_BASELINE, TargetEnv,
};

#[cfg(test)]
mod tests;

pub use es2022::ClassTransform;
use es2022::object_method_uses_lexical_super;
mod groups;
mod keys;
pub use es2020::lower_logical;
pub use es2020::lower_namespace_export;
pub use es2020::optional_chain::{
    OptionalChainMode, has_optional_chain, lower_optional_chain,
    lower_parenthesized_optional_callee,
};
pub use es2021::bigint_digits;
pub use es2021::{assignment_needs_temporaries, lower_assignment};
pub use es2022::{can_lower_static_block, lower_instance_fields, lower_static_block};
pub use es2026::{has_resources, lower_resources};
pub use helpers::is_repeatable;
use helpers::{
    assign, call_apply, member, nullish_conditional, nullish_value_or, repeatable,
    undefined_expression,
};
use keys::to_property_key;
pub use regex::regex_expression;
pub use runtime::RuntimeHelper;

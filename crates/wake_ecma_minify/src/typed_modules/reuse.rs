//! Replay a single successful terminal transformation for one sealed optimization template.
//! The optimizer owns the slot. In-flight modules keep only a weak hint, so eviction only
//! affects work, never correctness or the number of retained templates.

use std::sync::OnceLock;

use super::*;
use crate::typed_ir::SealedTemplate;

impl TypedModulePlan {
    /// Only a complete set of one-to-one static requests is eligible. Locate
    /// lowered operands by the sealed sentinel symbol, never by string value.
    /// The caller owns a private candidate plan and discards it on any miss.
    pub(crate) fn rebind_static_imports(
        &mut self,
        program: &TypedProgram,
        names: &HashMap<&str, &str>,
    ) -> Option<Vec<NodeId>> {
        if self.requests.len() != names.len() || self.finalized {
            return None;
        }
        let mut pending = HashSet::with_capacity(names.len());
        for request in &mut self.requests {
            if request.kind != TypedModuleRequestKind::StaticImport {
                return None;
            }
            let new = *names.get(request.specifier.as_str())?;
            if !pending.insert(new) {
                return None;
            }
            request.specifier = new.to_owned();
        }
        for namespace in &mut self.namespace_requests {
            namespace.specifier = names.get(namespace.specifier.as_str())?.to_string();
        }
        let mut sites = Vec::with_capacity(names.len());
        for node in program.nodes() {
            if let IrNodeData::CallExpression {
                callee, arguments, ..
            } = node.data()
                && !node.is_tombstone()
                && identifier_symbol(program, *callee) == Some(self.static_import_request.symbol)
            {
                let [source] = program.list(*arguments)?.items() else {
                    return None;
                };
                let new = *names.get(string_value(program, *source)?)?;
                if !pending.remove(new) {
                    return None;
                }
                sites.push(*source);
            }
        }
        pending.is_empty().then_some(sites)
    }
}

#[derive(Default)]
pub(crate) struct FinalizationSlot(OnceLock<Box<Template>>);

struct Template {
    facts: TypedFinalModuleFacts,
    input: TypedModulePlan,
    program: SealedTemplate,
    plan: TypedModulePlan,
    requests: Vec<TypedGeneratedModuleRequest>,
}

impl FinalizationSlot {
    /// An emission can use the result of a previous complete finalization
    /// only if it would also pass this slot's ordinary replay checks.
    pub(crate) fn emission_parameters(
        &self,
        program: &TypedProgram,
        plan: &TypedModulePlan,
        facts: &TypedFinalModuleFacts,
    ) -> Option<std::sync::Arc<[NodeId]>> {
        let template = self.0.get()?;
        if template.facts != *facts || !template.program.accepts(program) {
            return None;
        }
        let mut local = plan.clone();
        local.rebind_module(template.input.module_id);
        (local == template.input).then(|| template.program.parameters.clone())
    }

    pub(crate) fn finalize(
        &self,
        mut program: TypedProgram,
        mut plan: TypedModulePlan,
        facts: &TypedFinalModuleFacts,
    ) -> Result<FinalizedTypedProgram, TypedModuleError> {
        if let Some(template) = self.0.get() {
            if template.facts == *facts {
                // Only local liveness roots carry the issuing module's ID. Resolved
                // targets (including chunk IDs) must match without any rebinding.
                let issuer = plan.module_id;
                plan.rebind_module(template.input.module_id);
                if template.input == plan && template.program.instantiate(&mut program) {
                    let mut plan = template.plan.clone();
                    plan.rebind_module(issuer);
                    validate_no_pending_module_requests_after_validation(&program, &plan)?;
                    return Ok(FinalizedTypedProgram {
                        program,
                        plan,
                        generated_module_requests: template.requests.clone(),
                        parameters: Some(template.program.parameters.clone()),
                    });
                }
                plan.rebind_module(issuer);
            }
        } else if !plan.has_top_level_await
            && facts.request_rewrites.is_empty()
            && facts.resource_urls.is_empty()
            && facts.modules.len() <= 128
            && facts.modules.iter().all(|m| {
                m.request_kind == TypedModuleRequestKind::StaticImport
                    && matches!(
                        m.target,
                        TypedFinalModuleTarget::Internal {
                            async_dependency: false,
                            dynamic_chunk: None,
                            ..
                        }
                    )
            })
        {
            let input = plan.clone();
            let original = program.clone();
            let (mut output, _) = finalize_owned_typed_modules(program, plan, facts)?;
            if output.program.nodes().len() <= 2048
                && let Some(program) = SealedTemplate::new(original, &output.program)
            {
                // Competing workers may both compute a valid first result. Only one
                // immutable snapshot is retained, and each returns its own output.
                let parameters = program.parameters.clone();
                if self
                    .0
                    .set(Box::new(Template {
                        facts: facts.clone(),
                        input,
                        program,
                        plan: output.plan.clone(),
                        requests: output.generated_module_requests.clone(),
                    }))
                    .is_ok()
                {
                    output.parameters = Some(parameters);
                }
            }
            return Ok(output);
        }
        finalize_owned_typed_modules(program, plan, facts).map(|(output, _)| output)
    }
}

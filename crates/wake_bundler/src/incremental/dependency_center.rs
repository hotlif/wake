//! Lower the compiler-owned get API to real dynamic import edges. The
//! ordinary linker and sandbox linker then select their own execution strategy.
use std::{io, path::Path};
use wake_common::{FxHashSet, Interner, Span};
use wake_dependency_center::Request;
use wake_ecma_ast::{
    DependencyKind, Expression, ImportSpecifier, ModuleExportName, SourceType, Statement, Visit,
    walk_expression,
};
use wake_resolver::{ModuleIdentity, Resolver};

const MODULE: &str = "@crab-dev/dependencies";

struct Calls<'a> {
    interner: &'a Interner,
    references: FxHashSet<Span>,
    replacements: Vec<(Span, String)>,
}

impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_expression(&mut self, node: &Expression<'ast>) {
        if let Expression::Call(call) = node
            && !call.optional
            && let Expression::Identifier(object) = call.callee
            && self.references.contains(&object.span)
            && let [Expression::StringLiteral(value)] = call.arguments.as_slice()
            && let Some(key) = self.interner.resolve_js(value.value).as_str()
        {
            self.references.remove(&object.span);
            self.replacements.push((call.span, key.to_owned()));
            return;
        }
        walk_expression(self, node);
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(crate) fn may_lower(source: &str) -> bool {
    source.contains(MODULE)
}

pub(crate) fn lower(
    source: &mut String,
    path: &Path,
    ty: SourceType,
    resolver: &Resolver,
    platform: crate::BuildPlatform,
) -> io::Result<()> {
    if !may_lower(source) {
        return Ok(());
    }
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, ty);
    if parsed.has_errors() {
        return Ok(());
    }
    parsed.module.with_ast(|program| {
        let mut imports = Vec::new();
        let mut bindings = FxHashSet::default();
        for statement in &program.body {
            if let Statement::Import(import) = statement
                && interner.resolve_js(import.source).as_str() == Some(MODULE)
            {
                let [
                    ImportSpecifier::Named {
                        imported: ModuleExportName::Ident(name),
                        local,
                        ..
                    },
                ] = import.specifiers.as_slice()
                else {
                    return Err(invalid(
                        "expected import { get } from '@crab-dev/dependencies'",
                    ));
                };
                if interner.resolve(name.name) != "get" {
                    return Err(invalid("@crab-dev/dependencies only exports get"));
                }
                bindings.insert(local.span);
                imports.push((import.span, "export {};".to_owned()));
            }
        }
        if imports.is_empty() {
            return Ok(());
        }
        let model = wake_ecma_semantic::analyze(program, &interner);
        let references = model
            .references
            .iter()
            .filter_map(|r| {
                let symbol = &model.symbols[r.resolved? as usize];
                bindings.contains(&symbol.span).then_some(r.span)
            })
            .collect();
        let mut calls = Calls {
            interner: &interner,
            references,
            replacements: Vec::new(),
        };
        calls.visit_program(program);
        if !calls.references.is_empty() {
            return Err(invalid(
                "get requires a literal package name with an optional exact version",
            ));
        }
        let profile = super::resolution_profile(platform, DependencyKind::DynamicImport);
        for (span, key) in calls.replacements {
            let request =
                Request::parse(&key).ok_or_else(|| invalid(format!("invalid dependency {key}")))?;
            let version = resolved_version(
                resolver,
                path.parent().unwrap_or(Path::new(".")),
                request.name,
                profile,
            )
            .ok_or_else(|| invalid(format!("cannot resolve dependency {key}")))?;
            if request.version.is_some_and(|v| version != v) {
                return Err(invalid(format!("installed package does not match {key}")));
            }
            imports.push((span, format!("import(\"{}\")", request.name)));
        }
        imports.sort_unstable_by_key(|(span, _)| span.lo);
        for (span, value) in imports.into_iter().rev() {
            source.replace_range(span.lo as usize..span.hi as usize, &value);
        }
        Ok(())
    })
}

fn resolved_version(
    resolver: &Resolver,
    issuer: &Path,
    name: &str,
    profile: &wake_resolver::ResolutionProfile,
) -> Option<String> {
    let resolved = resolver
        .resolve_module_with_profile(name, issuer, profile)
        .ok()?;
    match resolved.identity {
        ModuleIdentity::Package { package, .. } if package.name == name => Some(package.version),
        _ => None,
    }
}

/// Editor declarations must use the same browser conditions and package identity as get().
pub fn dependency_versions(
    resolver: &Resolver,
    issuer: &Path,
    names: &[String],
) -> std::collections::BTreeMap<String, String> {
    let profile =
        super::resolution_profile(crate::BuildPlatform::Browser, DependencyKind::DynamicImport);
    names
        .iter()
        .filter_map(|name| {
            let request = Request::parse(name)?;
            if request.version.is_some() {
                return None;
            }
            Some((
                name.clone(),
                resolved_version(resolver, issuer, name, profile)?,
            ))
        })
        .collect()
}

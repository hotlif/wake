use crate::suites::Case;
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use wake_common::{Interner, Span};
use wake_ecma_ast::{Expression, SourceType, Statement, Visit, walk_expression, walk_statement};
use wake_ecma_parser::parse;

struct Spans<'s>(&'s str, bool, bool);
impl Spans<'_> {
    fn check(&mut self, span: Span) {
        if !span.is_dummy() && self.0.get(span.lo as usize..span.hi as usize).is_none() {
            self.1 = false
        }
    }
}
impl<'a> Visit<'a> for Spans<'_> {
    fn visit_statement(&mut self, node: &Statement<'a>) {
        self.check(node.span());
        walk_statement(self, node)
    }
    fn visit_expression(&mut self, node: &Expression<'a>) {
        self.check(node.span());
        if let Expression::MetaProperty(m) = node
            && self
                .0
                .get(m.span.lo as usize..m.span.hi as usize)
                .is_some_and(|text| text.starts_with("import"))
        {
            self.2 = true;
        }
        walk_expression(self, node)
    }
}

fn run(case: &Case) -> Result<(), (&'static str, String)> {
    let interner = Interner::new();
    let out = wake_ecma_parser::parse_with_syntax(&case.source, &interner, case.kind, case.syntax);
    if let Some(expected) = case.required_diagnostic {
        let mut errors = out.diagnostics.iter().filter(|d| d.is_error());
        if let Some(d) = errors.find(|d| d.message != expected) {
            return Err((
                "unexpected-diagnostic",
                format!("expected only {expected}, got {}", d.message),
            ));
        }
        return if out.has_errors() {
            Ok(())
        } else {
            Err(("accepted-invalid", expected.into()))
        };
    }
    // For invalid parser options the adapter has checked the configuration
    // diagnostic. Still require a clean round trip of the underlying source.
    if case.negative && case.option_error.is_none() {
        return if out.has_errors() {
            Ok(())
        } else {
            Err(("accepted-invalid", "expected a syntax error".into()))
        };
    }
    if let Some(error) = out.diagnostics.iter().find(|d| d.is_error()) {
        return Err(("parse", error.message.clone()));
    }
    let (js, requires_module) = out.module.with_ast(|program| {
        let mut spans = Spans(&case.source, true, false);
        spans.visit_program(program);
        if !spans.1 || program.source_type != case.kind {
            return Err(("ast", "invalid span or source type".into()));
        }
        let _model = wake_ecma_semantic::analyze(program, &interner);
        Ok((wake_ecma_codegen::codegen(program, &interner), spans.2))
    })?;
    // TypeScript also accepts scripts (including await as an identifier).
    // Preserve the module goal for ESM syntax and top-level await.
    let script = case.kind.is_typescript()
        && !out.has_top_level_await
        && !requires_module
        && out.module.with_ast(|program| {
            !program.body.iter().any(|s| {
                if matches!(s,Statement::VariableDeclaration(d) if d.kind.is_using()) {
                    return true;
                }
                matches!(
                    s,
                    Statement::Import(_)
                        | Statement::ExportNamed(_)
                        | Statement::ExportDefault(_)
                        | Statement::ExportAll(_)
                )
            })
        });
    let emitted = if case.kind == SourceType::Script || script {
        SourceType::Script
    } else {
        SourceType::Module
    };
    let result = parse(&js, &Interner::new(), emitted);
    if let Some(error) = result.diagnostics.iter().find(|d| d.is_error()) {
        return Err(("reparse", error.message.clone()));
    }
    Ok(())
}

pub struct Outcome {
    pub status: String,
    pub detail: String,
}

// Workers never run fixture code. A stuck parser cannot be unwound safely,
// so the watchdog terminates the entire command before any baseline is saved.
pub fn execute(cases: &[Case]) -> Vec<Outcome> {
    let count = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(16)
        .min(cases.len());
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let handles: Vec<_> = cases
            .chunks(cases.len().div_ceil(count))
            .enumerate()
            .map(|(i, chunk)| {
                let notify = tx.clone();
                thread::Builder::new()
                    .stack_size(32 * 1024 * 1024)
                    .spawn_scoped(scope, move || {
                        let results: Vec<_> = chunk
                            .iter()
                            .map(|case| {
                                if let Some(reason) = case.skip {
                                    return Outcome {
                                        status: format!("skip:{reason}"),
                                        detail: String::new(),
                                    };
                                }
                                notify
                                    .send((i, Some((Instant::now(), case.id.as_str()))))
                                    .unwrap();
                                match std::panic::catch_unwind(|| run(case)) {
                                    Ok(Ok(())) => Outcome {
                                        status: "pass".into(),
                                        detail: String::new(),
                                    },
                                    Ok(Err((stage, detail))) => Outcome {
                                        status: format!("fail:{stage}"),
                                        detail,
                                    },
                                    Err(_) => {
                                        eprintln!("panic in {}", case.id);
                                        std::process::exit(2)
                                    }
                                }
                            })
                            .collect();
                        notify.send((i, None)).unwrap();
                        results
                    })
                    .unwrap()
            })
            .collect();
        drop(tx);
        let mut active = vec![None; count];
        let mut checked = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok((i, v)) => active[i] = v,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            if checked.elapsed() >= Duration::from_secs(1) {
                for (start, id) in active.iter().flatten() {
                    if start.elapsed() > Duration::from_secs(15) {
                        eprintln!("timeout in {id}");
                        std::process::exit(2)
                    }
                }
                checked = Instant::now();
            }
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    })
}

#[test]
fn script_goal_is_not_used_for_exported_typescript() {
    let mut case = Case::new(
        "test.ts",
        "const f=(await)=>0;".into(),
        SourceType::TypeScript,
        false,
    );
    case.syntax.allow_await_identifier = true;
    assert!(run(&case).is_ok());
    case.source.insert_str(0, "export ");
    assert!(run(&case).is_err());
}

#[test]
fn required_early_error_rejects_success_and_unrelated_errors() {
    let mut case = Case::new(
        "input.ts",
        "export default 0".into(),
        SourceType::TypeScript,
        true,
    );
    case.required_diagnostic = Some("重复默认导出");
    assert_eq!(run(&case).unwrap_err().0, "accepted-invalid");
    case.source = "const = ;".into();
    assert_eq!(run(&case).unwrap_err().0, "unexpected-diagnostic");
    case.source = "export default 0; export default 1;".into();
    assert!(run(&case).is_ok());
}

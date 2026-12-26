use crate::suites::Case;
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use wake_common::{Interner, Span};
use wake_ecma_ast::{Expression, SourceType, Statement, Visit, walk_expression, walk_statement};
use wake_ecma_parser::parse;

struct Spans<'s>(&'s str, bool);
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
        walk_expression(self, node)
    }
}

fn run(case: &Case) -> Result<(), (&'static str, String)> {
    let interner = Interner::new();
    let out = parse(&case.source, &interner, case.kind);
    if case.negative {
        return if out.has_errors() {
            Ok(())
        } else {
            Err(("accepted-invalid", "expected a syntax error".into()))
        };
    }
    if let Some(error) = out.diagnostics.iter().find(|d| d.is_error()) {
        return Err(("parse", error.message.clone()));
    }
    let js = out.module.with_ast(|program| {
        let mut spans = Spans(&case.source, true);
        spans.visit_program(program);
        if !spans.1 || program.source_type != case.kind {
            return Err(("ast", "invalid span or source type".into()));
        }
        let _model = wake_ecma_semantic::analyze(program, &interner);
        Ok(wake_ecma_codegen::codegen(program, &interner))
    })?;
    let emitted = if case.kind == SourceType::Script {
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

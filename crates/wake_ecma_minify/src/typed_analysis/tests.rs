use wake_common::Interner;
use wake_ecma_ast::SourceType;

use super::*;

fn lower_source(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "fixture failed to parse: {:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn root_body(program: &TypedProgram) -> ListId {
    match program.node(program.root()).unwrap().data() {
        IrNodeData::Program { body, .. } => *body,
        other => panic!("expected Program root, found {other:?}"),
    }
}

fn symbol_named(program: &TypedProgram, spelling: &str) -> SymbolId {
    program
        .symbols()
        .iter()
        .enumerate()
        .find_map(|(symbol, metadata)| {
            (metadata.original_name() == spelling).then_some(symbol as SymbolId)
        })
        .unwrap_or_else(|| panic!("missing symbol {spelling}"))
}

fn read_names(program: &TypedProgram, analysis: &TypedAnalysis, symbol: SymbolId) -> Vec<NameId> {
    let mut reads = analysis.symbol(symbol).unwrap().reads().to_vec();
    reads.sort_unstable_by_key(|name| {
        analysis
            .name_use(*name)
            .map(|name_use| name_use.node().index())
            .unwrap_or(usize::MAX)
    });
    assert!(reads.iter().all(|name| {
        program
            .name(*name)
            .is_some_and(|name| name.symbol() == Some(symbol))
    }));
    reads
}

#[test]
fn legacy_copy_guard_is_rebuilt_from_live_syntax_and_inherits_strict_contexts() {
    let mut program = lower_source(
        "if(false){function item(){}} consume(1);",
        SourceType::Script,
    );
    assert!(
        TypedAnalysis::rebuild(&program)
            .unwrap()
            .has_legacy_block_functions()
    );
    let body = root_body(&program);
    program.splice_list(body, 0..1, &[]).unwrap();
    assert!(
        !TypedAnalysis::rebuild(&program)
            .unwrap()
            .has_legacy_block_functions()
    );
    for (source, kind, expected) in [
        ("{function item(){}}", SourceType::Module, false),
        (
            "'use strict';{function item(){}}",
            SourceType::Script,
            false,
        ),
        (
            "function strict(){'use strict';{function item(){}}}",
            SourceType::Script,
            false,
        ),
        (
            "const strict=()=>{'use strict';{function item(){}}}",
            SourceType::Script,
            false,
        ),
        (
            "class C {method(){{function item(){}}} static {{function item(){}}}}",
            SourceType::Script,
            false,
        ),
        (
            "{async function item(){}} {function* generator(){}}",
            SourceType::Script,
            false,
        ),
        ("if(flag) function item(){}", SourceType::Script, true),
        (
            "const obj={method(){{function item(){}}}}",
            SourceType::Script,
            true,
        ),
    ] {
        let program = lower_source(source, kind);
        assert_eq!(
            TypedAnalysis::rebuild(&program)
                .unwrap()
                .has_legacy_block_functions(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn rebuild_after_structural_deletion_drops_references_and_cfg_nodes() {
    let mut program = lower_source(
        "let retained=1;consume(retained);consume(2);",
        SourceType::Script,
    );
    let symbol = symbol_named(&program, "retained");
    let before = TypedAnalysis::rebuild(&program).unwrap();
    assert_eq!(before.reference_count(symbol), 1);
    let before_blocks = before.cfg().blocks().len();

    let body = root_body(&program);
    let removed = program.splice_list(body, 1..2, &[]).unwrap();
    assert_eq!(removed.len(), 1);
    let after = TypedAnalysis::rebuild(&program).unwrap();
    assert_eq!(after.revision(), program.revision());
    assert_eq!(after.reference_count(symbol), 0);
    assert!(after.cfg().blocks().len() < before_blocks);
    assert!(program.node(removed[0]).unwrap().is_tombstone());
}

#[test]
fn closure_capture_is_derived_from_function_boundaries() {
    let program = lower_source(
        "let captured=1;function read(){return captured}",
        SourceType::Script,
    );
    let symbol = symbol_named(&program, "captured");
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let facts = analysis.symbol(symbol).unwrap();
    assert!(facts.escape().captured());
    assert!(facts.escape().returned_or_thrown());
    let read = facts.reads()[0];
    assert_ne!(
        analysis
            .scope(facts.declaration_scope().unwrap())
            .unwrap()
            .function_boundary(),
        analysis
            .scope(analysis.name_use(read).unwrap().scope())
            .unwrap()
            .function_boundary()
    );
}

#[test]
fn direct_eval_freezes_visible_environment_but_not_sibling_scope() {
    let program = lower_source(
        "function guarded(){let frozen=1;eval('frozen')}function sibling(){let free=2;return free}",
        SourceType::Script,
    );
    let frozen = symbol_named(&program, "frozen");
    let free = symbol_named(&program, "free");
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    assert!(analysis.symbol(frozen).unwrap().is_frozen());
    assert!(
        analysis
            .symbol(frozen)
            .unwrap()
            .escape()
            .dynamically_observed()
    );
    assert!(!analysis.symbol(free).unwrap().is_frozen());
    assert!(
        analysis
            .scopes()
            .iter()
            .any(|scope| scope.contains_direct_eval())
    );
}

#[test]
fn with_freezes_only_its_visible_and_nested_local_environment() {
    let program = lower_source(
        "function guarded(box){let visible=1;with(box){let nested=2;visible+nested}}function sibling(){let free=3;return free}",
        SourceType::Script,
    );
    let visible = symbol_named(&program, "visible");
    let nested = symbol_named(&program, "nested");
    let free = symbol_named(&program, "free");
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    assert!(analysis.symbol(visible).unwrap().is_frozen());
    assert!(analysis.symbol(nested).unwrap().is_frozen());
    assert!(!analysis.symbol(free).unwrap().is_frozen());
    assert!(analysis.scopes().iter().any(|scope| scope.contains_with()));
}

#[test]
fn tdz_solver_distinguishes_reads_before_and_after_initialization() {
    let program = lower_source(
        "consume(value);let value=1;consume(value);",
        SourceType::Script,
    );
    let value = symbol_named(&program, "value");
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let reads = read_names(&program, &analysis, value);
    assert_eq!(reads.len(), 2);
    assert_eq!(
        analysis.read_is_definitely_initialized(reads[0]),
        Some(false)
    );
    assert_eq!(
        analysis.read_is_definitely_initialized(reads[1]),
        Some(true)
    );
}

#[test]
fn small_initialization_states_skip_projection_and_preserve_symbol_boundaries() {
    for n in [1, 63, 64, 65, 129] {
        let mut source = String::new();
        for i in 0..n {
            source.push_str(&format!("use(x{i});let x{i}=1;use(x{i});"));
        }
        let program = lower_source(&source, SourceType::Script);
        assert_eq!(program.symbols().len(), n);
        DOMAIN_PROJECTIONS.set(0);
        let analysis = TypedAnalysis::rebuild(&program).unwrap();
        assert_eq!(DOMAIN_PROJECTIONS.get(), 0);
        assert_eq!(
            analysis.definitely_initialized_reads,
            initialization_reference::solve_definite_initialization(
                analysis.cfg(),
                program.names().len(),
                n,
            )
        );
        for i in 0..n {
            let symbol = symbol_named(&program, &format!("x{i}"));
            let reads = read_names(&program, &analysis, symbol);
            assert_eq!(
                analysis.read_is_definitely_initialized(reads[0]),
                Some(false)
            );
            assert_eq!(
                analysis.read_is_definitely_initialized(reads[1]),
                Some(true)
            );
        }
    }
}

#[test]
fn initialization_matches_full_module_reference_for_control_flow_and_captures() {
    let source = r#"
            consume(outer); let outer = 1;
            function left(flag) {
                consume(local); let local;
                if (flag) local = outer;
                while (flag) { consume(local); if (outer) break; flag--; }
                try { consume(local); } catch (error) { consume(error); }
                finally { consume(outer); }
                return () => local + outer;
            }
            function right(flag) {
                for (let i = 0; i < flag; i++) consume(i);
                switch (flag) { case 0: let branch = 1; consume(branch); break; default: consume(outer); }
                return outer;
            }
        "#;
    let program = lower_source(source, SourceType::Script);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    for seed in 0..32 {
        let mut cfg = analysis.cfg().clone();
        if seed != 0 {
            // Exercise disconnected blocks, rootless cycles and joins between multiple
            // roots in addition to graphs currently produced by the syntax builder.
            cfg.edges
                .retain(|edge| (edge.from.index() * 7 + edge.to.index() + seed) % 5 != 0);
            for from in 0..cfg.blocks.len() {
                if (from + seed) % 7 == 0 {
                    cfg.edges.push(TypedCfgEdge {
                        from: cfg.blocks[from].id,
                        to: cfg.blocks[(from * 13 + seed) % cfg.blocks.len()].id,
                        kind: TypedCfgEdgeKind::Normal,
                    });
                }
            }
        }
        assert_eq!(
            solve_definite_initialization(&cfg, program.names().len(), program.symbols().len()),
            initialization_reference::solve_definite_initialization(
                &cfg,
                program.names().len(),
                program.symbols().len()
            ),
            "graph variant {seed}",
        );
    }
}

#[test]
fn initialization_matches_reference_across_word_boundaries_and_back_edges() {
    let mut source = String::from("let flag = false; while (flag) {");
    for i in 0..137 {
        source.push_str(&format!("use(x{i});let x{i}=false;if (flag) use(x{i});"));
    }
    source.push_str("if(flag) continue; use(x0,x63,x64,x127,x128); }");
    let program = lower_source(&source, SourceType::Script);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let mut cfg = analysis.cfg().clone();
    let expected = initialization_reference::solve_definite_initialization(
        &cfg,
        program.names().len(),
        program.symbols().len(),
    );
    assert_eq!(analysis.definitely_initialized_reads, expected);
    cfg.edges.reverse();
    assert_eq!(
        solve_definite_initialization(&cfg, program.names().len(), program.symbols().len(),),
        expected
    );
}

#[test]
fn dense_tdz_state_tracks_symbols_across_multiple_machine_words() {
    let mut source = String::new();
    for index in 0..130 {
        source.push_str(&format!(
            "let filler{index}={index};consume(filler{index});"
        ));
    }
    source.push_str("consume(wide);let wide=1;consume(wide);");
    let program = lower_source(&source, SourceType::Script);
    let wide = symbol_named(&program, "wide");
    assert!(
        wide >= 128,
        "fixture must cross two dense-set word boundaries"
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let reads = read_names(&program, &analysis, wide);
    assert_eq!(reads.len(), 2);
    assert_eq!(
        analysis.read_is_definitely_initialized(reads[0]),
        Some(false)
    );
    assert_eq!(
        analysis.read_is_definitely_initialized(reads[1]),
        Some(true)
    );
}

#[test]
fn independent_function_initialization_state_scales_with_local_reads() {
    let mut source = String::from("let captured=1;");
    for index in 0..256 {
        source.push_str(&format!(
            "function f{index}(flag){{consume(value);let value=flag;consume(value,captured);}}"
        ));
    }
    let program = lower_source(&source, SourceType::Script);
    DOMAIN_PROJECTIONS.set(0);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    assert_eq!(DOMAIN_PROJECTIONS.get(), 1);
    let domains = initialization_domains(analysis.cfg());
    assert_eq!(domains.len(), 256);
    assert!(domains.iter().all(|domain| domain.symbol_count == 3));
    let local_words: usize = domains
        .iter()
        .map(|domain| domain.cfg.blocks.len() * domain.symbol_count.div_ceil(64))
        .sum();
    let full_words = analysis.cfg().blocks.len() * program.symbols().len().div_ceil(64);
    assert!(
        local_words * 8 < full_words,
        "state must not multiply each function by unrelated symbols"
    );
    assert_eq!(
        analysis.definitely_initialized_reads,
        initialization_reference::solve_definite_initialization(
            analysis.cfg(),
            program.names().len(),
            program.symbols().len()
        )
    );

    let builder = CfgBuilder::new(
        &program,
        &analysis.scopes,
        &analysis.node_scopes,
        &analysis.name_uses,
        &analysis.symbols,
    );
    for (index, scope) in analysis.scopes.iter().enumerate() {
        let expected = analysis
            .symbols
            .iter()
            .filter(|facts| {
                facts.declaration_scope.is_some_and(|declaration| {
                    analysis.scopes[declaration.index()].function_boundary
                        == scope.function_boundary
                }) && matches!(
                    program.symbol(facts.symbol).unwrap().decl_kind(),
                    DeclKind::Var | DeclKind::Function | DeclKind::Import | DeclKind::Param
                )
            })
            .map(|facts| facts.symbol)
            .collect();
        assert_eq!(
            builder.entry_initialized(TypedScopeId(index as u32)),
            expected
        );
    }
}

#[test]
fn boundary_pruning_preserves_the_full_walks_name_queries() {
    let program = lower_source(
        r#"
            const outer=1;
            function parent(arg=()=>outer) {
                const object={ [outer](value=outer) { return ()=>value+outer; } };
                class Child extends factory(outer) {
                    [outer]=outer;
                    method(value=outer) { return value+outer; }
                    static { consume(outer); }
                }
                return consume(object, Child, function nested(local=outer){return ()=>local;});
            }
        "#,
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    for root in program.preorder().unwrap() {
        let Some(scope) = analysis.node_scopes[root.index()] else {
            continue;
        };
        let boundary = analysis.scopes[scope.index()].function_boundary;
        let names = |nodes: Vec<NodeId>| {
            nodes
                .into_iter()
                .filter_map(|node| {
                    let IrNodeData::Name { name } = program.node(node)?.data() else {
                        return None;
                    };
                    let usage = analysis.name_uses[name.index()]?;
                    (usage.access.reads()
                        && analysis.scopes[usage.scope.index()].function_boundary == boundary)
                        .then_some(*name)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(
                same_boundary_preorder(
                    &program,
                    &analysis.scopes,
                    &analysis.node_scopes,
                    root,
                    boundary
                )
                .unwrap()
            ),
            names(program.subtree_preorder(root).unwrap()),
            "root {root:?}",
        );
    }
    let mut source = String::from("consume(function nested(){");
    for _ in 0..1024 {
        source.push_str("consume(globalValue);");
    }
    source.push_str("});");
    let large = lower_source(&source, SourceType::Script);
    let analysis = TypedAnalysis::rebuild(&large).unwrap();
    let local = same_boundary_preorder(
        &large,
        &analysis.scopes,
        &analysis.node_scopes,
        large.root(),
        TypedScopeId(0),
    )
    .unwrap();
    assert!(
        local.len() < 20,
        "outer query must not visit the nested function body"
    );
    assert!(large.preorder().unwrap().len() > 4096);
}

#[test]
fn member_getter_unknown_call_and_proxy_construction_stay_observable() {
    let program = lower_source(
        "const object={get value(){return 1}};object.value;unknown(object);new Proxy(object,{});",
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let member = program
        .nodes()
        .iter()
        .find(|node| matches!(node.data(), IrNodeData::MemberExpression { .. }))
        .unwrap()
        .id();
    let member_effect = analysis.effect(member).unwrap();
    assert!(member_effect.reads_member());
    assert!(member_effect.may_have_side_effects());
    assert!(member_effect.may_throw());

    for node in program.nodes().iter().filter(|node| {
        matches!(
            node.data(),
            IrNodeData::CallExpression { .. } | IrNodeData::NewExpression { .. }
        )
    }) {
        let effect = analysis.effect(node.id()).unwrap();
        assert!(effect.calls_unknown());
        assert!(effect.may_have_side_effects());
        assert!(effect.may_throw());
    }
}

#[test]
fn primitive_coercion_and_throw_boundaries_are_conservative() {
    let program = lower_source(
        "1n+1;+1n;null in null;null instanceof null;1+2;1n+2n;",
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let mut mixed_bigint = None;
    let mut bigint_add = None;
    let mut numeric_add = None;
    let mut unary_bigint = None;
    let mut throwing_relations = Vec::new();
    for node in program.preorder().unwrap() {
        match program.node(node).unwrap().data() {
            IrNodeData::BinaryExpression {
                operator: BinaryOperator::Add,
                left,
                right,
            } => match (
                program.node(*left).unwrap().data(),
                program.node(*right).unwrap().data(),
            ) {
                (IrNodeData::BigIntLiteral { .. }, IrNodeData::NumberLiteral { .. }) => {
                    mixed_bigint = Some(node)
                }
                (IrNodeData::BigIntLiteral { .. }, IrNodeData::BigIntLiteral { .. }) => {
                    bigint_add = Some(node)
                }
                (IrNodeData::NumberLiteral { .. }, IrNodeData::NumberLiteral { .. }) => {
                    numeric_add = Some(node)
                }
                _ => {}
            },
            IrNodeData::UnaryExpression {
                operator: UnaryOperator::Plus,
                argument,
            } if matches!(
                program.node(*argument).map(|node| node.data()),
                Some(IrNodeData::BigIntLiteral { .. })
            ) =>
            {
                unary_bigint = Some(node)
            }
            IrNodeData::BinaryExpression {
                operator: BinaryOperator::In | BinaryOperator::Instanceof,
                ..
            } => throwing_relations.push(node),
            _ => {}
        }
    }
    for node in [mixed_bigint.unwrap(), unary_bigint.unwrap()]
        .into_iter()
        .chain(throwing_relations)
    {
        let effect = analysis.effect(node).unwrap();
        assert!(effect.may_throw(), "node {node:?} lost its throw boundary");
        assert!(effect.may_have_side_effects());
    }
    for node in [numeric_add.unwrap(), bigint_add.unwrap()] {
        let effect = analysis.effect(node).unwrap();
        assert!(!effect.may_throw());
        assert!(!effect.may_have_side_effects());
    }
}

#[test]
fn await_yield_and_await_for_of_are_suspension_points() {
    let program = lower_source(
        "async function load(value){await value;for await(const item of value){yieldValue(item)}}function* generate(value){yield value}",
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let suspensions = program
        .nodes()
        .iter()
        .filter(|node| {
            matches!(
                node.data(),
                IrNodeData::AwaitExpression { .. }
                    | IrNodeData::YieldExpression { .. }
                    | IrNodeData::ForOfStatement { is_await: true, .. }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(suspensions.len(), 3);
    for node in suspensions {
        let effect = analysis.effect(node.id()).unwrap();
        assert!(effect.suspends());
        assert!(effect.may_have_side_effects());
        assert!(effect.may_throw());
    }
}

#[test]
fn try_finally_cfg_has_normal_exception_and_finally_paths() {
    let program = lower_source(
        "function work(flag){try{if(flag)return step();throw fail()}catch(error){recover(error)}finally{cleanup()}}",
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    assert!(
        analysis
            .cfg()
            .blocks()
            .iter()
            .any(|block| block.kind() == TypedCfgBlockKind::TryDispatch)
    );
    let finally = analysis
        .cfg()
        .blocks()
        .iter()
        .find(|block| block.kind() == TypedCfgBlockKind::FinallyEntry)
        .expect("finally entry")
        .id();
    assert!(
        analysis
            .cfg()
            .edges()
            .iter()
            .any(|edge| { edge.to() == finally && edge.kind() == TypedCfgEdgeKind::Finally })
    );
    assert!(
        analysis
            .cfg()
            .edges()
            .iter()
            .any(|edge| { edge.kind() == TypedCfgEdgeKind::Exception })
    );
}

//! Scoped explicit resource management. The compiler constructs the control flow
//! in Rust. The output helper implements the disposal stack once per module.
use crate::member;
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::*;

/// Output code only. Capture each disposer during registration, and preserve
/// synchronous disposal until the first asynchronous record is popped.
pub const DISPOSAL_FACTORY: &str = r#"function(){
    var stack=[],failed=false,error;
    function fail(next){
        if(failed){
            if(typeof SuppressedError==="function"){
                next=new SuppressedError(next,error,"An error was suppressed during disposal.");
            }else{
                var e=new Error("An error was suppressed during disposal.");
                Object.defineProperties(e,{name:{value:"SuppressedError",configurable:true,writable:true},error:{value:next,configurable:true,writable:true},suppressed:{value:error,configurable:true,writable:true}});
                next=e;
            }
        }
        failed=true;
        error=next;
    }
    function add(value,wait){
        var fn,sync=false;
        if(value===null||value===void 0){
            if(wait)stack.push([value,void 0,true,false]);
            return value;
        }
        if(typeof value!=="object"&&typeof value!=="function")throw new TypeError("Object expected");
        if(wait)fn=value[Symbol.asyncDispose||Symbol.for("Symbol.asyncDispose")];
        if(fn===null||fn===void 0){
            fn=value[Symbol.dispose||Symbol.for("Symbol.dispose")];
            sync=true;
        }
        if(typeof fn!=="function")throw new TypeError("Object is not disposable");
        stack.push([value,fn,wait,sync]);
        return value;
    }
    function drain(){
        while(stack.length){
            var record=stack.pop();
            try{
                var result=record[1]&&Reflect.apply(record[1],record[0],[]);
                if(record[2])return Promise.resolve(record[3]?void 0:result).then(drain,reject);
            }catch(e){
                if(record[2]&&record[3])return Promise.reject(e).then(drain,reject);
                fail(e);
            }
        }
        if(failed)throw error;
    }
    function reject(e){fail(e);return drain()}
    return {add:add,fail:fail,drain:drain};
}"#;

pub fn has_resources(body: &[Statement<'_>]) -> bool {
    body.iter()
        .any(|s| matches!(s,Statement::VariableDeclaration(d) if d.kind.is_using()))
}

pub fn lower_resources<'a>(
    arena: &'a Bump,
    interner: &Interner,
    body: &mut AVec<'a, Statement<'a>>,
    span: Span,
    factory: Atom,
    context: Atom,
    caught: Atom,
) {
    let ctx = Ident::new(span, context);
    let error = Ident::new(span, caught);
    let ident = |id| Expression::Identifier(&*arena.alloc(id));
    let call = |callee, args: &[Expression<'a>]| {
        let mut arguments = AVec::with_capacity_in(args.len(), arena);
        arguments.extend_from_slice(args);
        Expression::Call(arena.alloc(CallExpression {
            span,
            callee,
            arguments,
            optional: false,
        }))
    };
    let method =
        |key, args: &[Expression<'a>]| call(member(arena, interner, span, ident(ctx), key), args);
    let mut statements = AVec::with_capacity_in(body.len(), arena);
    let mut wait = false;
    let mut directives = true;
    let mut outer = AVec::new_in(arena);
    for stmt in body.iter().copied() {
        if directives
            && matches!(stmt,Statement::Expression(e) if matches!(e.expression,Expression::StringLiteral(_)))
        {
            outer.push(stmt);
            continue;
        }
        directives = false;
        if matches!(stmt, Statement::Import(_)) {
            outer.push(stmt);
            continue;
        }
        if let Statement::VariableDeclaration(d) = stmt
            && d.kind.is_using()
        {
            let asynchronous = d.kind == VarKind::AwaitUsing;
            wait |= asynchronous;
            let mut declarations = AVec::new_in(arena);
            for item in d.declarations.iter() {
                let init = item.init.map(|value| {
                    method(
                        "add",
                        &[
                            value,
                            Expression::BooleanLiteral(arena.alloc(BooleanLiteral {
                                span: item.span,
                                value: asynchronous,
                            })),
                        ],
                    )
                });
                declarations.push(VariableDeclarator {
                    span: item.span,
                    id: item.id,
                    init,
                });
            }
            statements.push(Statement::VariableDeclaration(arena.alloc(
                VariableDeclaration {
                    span: d.span,
                    kind: VarKind::Const,
                    declarations,
                },
            )));
        } else {
            statements.push(stmt)
        }
    }
    let mut declarations = AVec::new_in(arena);
    declarations.push(VariableDeclarator {
        span,
        id: Pattern::Ident(arena.alloc(ctx)),
        init: Some(call(ident(Ident::new(span, factory)), &[])),
    });
    outer.push(Statement::VariableDeclaration(arena.alloc(
        VariableDeclaration {
            span,
            kind: VarKind::Const,
            declarations,
        },
    )));
    let block = |expression| {
        let mut body = AVec::new_in(arena);
        body.push(Statement::Expression(
            arena.alloc(ExpressionStatement { span, expression }),
        ));
        &*arena.alloc(BlockStatement { span, body })
    };
    let dispose = method("drain", &[]);
    let finish = if wait {
        Expression::Await(arena.alloc(AwaitExpression {
            span,
            argument: dispose,
        }))
    } else {
        dispose
    };
    outer.push(Statement::Try(arena.alloc(TryStatement {
        span,
        block: arena.alloc(BlockStatement {
            span,
            body: statements,
        }),
        handler: Some(arena.alloc(CatchClause {
            span,
            param: Some(Pattern::Ident(arena.alloc(error))),
            body: block(method("fail", &[ident(error)])),
        })),
        finalizer: Some(block(finish)),
    })));
    *body = outer;
}

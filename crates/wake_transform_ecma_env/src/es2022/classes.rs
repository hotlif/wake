//! Keep the home object and private brands local to each evaluation of a class.
use super::{
    ClassTransform,
    rewrite::{Context, Refs},
};
use crate::{EcmaFeature as F, RuntimeHelper, undefined_expression};
use wake_common::Span;
use wake_ecma_ast::*;

pub(crate) const SUPER_GET: &str = r#"function(home,key,receiver){
 var p=Object.getPrototypeOf(home),d;
 while(p!==null){
 d=Object.getOwnPropertyDescriptor(p,key);
 if(d)return d.get?d.get.call(receiver):d.value;
 p=Object.getPrototypeOf(p)
 }
}"#;
pub(crate) const SLOT: &str = r#"function(){
 var map=new WeakMap();
 function box(o){if(!map.has(o))throw new TypeError("Invalid private receiver");return map.get(o)}
 return {init:function(o,v,method){
 if(map.has(o))throw new TypeError("Duplicate private member");
 var b={value:v};if(method)Object.freeze(b);map.set(o,b)
 },box:box,bind:function(o){return Function.prototype.bind.call(box(o).value,o)},
 has:function(o){if(o===null||(typeof o!=="object"&&typeof o!=="function"))throw new TypeError("Expected object");return map.has(o)}}
}"#;
pub(crate) const CLASS: &str = r#"function(name,base,ctor,methods){
 function Type(){
 if(!(this instanceof Type))throw new TypeError("Expected constructor call");
 if(base!==void 0){
 var obj=Reflect.construct(base,Array.prototype.slice.call(arguments),this.constructor);
 if(ctor)ctor.apply(obj,arguments);
 return obj
 }
 if(ctor)return ctor.apply(this,arguments)
 }
 Object.defineProperty(Type,"name",{value:name,configurable:true});
 Object.defineProperty(Type,"length",{value:ctor?ctor.length:0,configurable:true});
 if(base!==void 0){
 if(base!==null&&typeof base!=="function")throw new TypeError("Invalid superclass");
 Type.prototype=Object.create(base===null?null:base.prototype,{constructor:{value:Type,writable:true,configurable:true}});
 if(base!==null)Object.setPrototypeOf(Type,base)
 }
 Object.defineProperty(Type,"prototype",{writable:false});
 for(var i=0;i<methods.length;i++){
 var m=methods[i],d={configurable:true};
 if(m[2]==="value")d.writable=true;
 d[m[2]]=m[3];
 Object.defineProperty(m[3],"name",{value:(m[2]==="value"?"":m[2]+" ")+m[1],configurable:true});
 Object.defineProperty(m[0]?Type:Type.prototype,m[1],d)
 }
 return Type
}"#;

impl<'a> ClassTransform<'a, '_> {
    pub fn lower_classes(&mut self, body: &mut AVec<'a, Statement<'a>>, block: bool) {
        let mut default_export = None;
        for stmt in body.iter_mut() {
            let (class, export) = match *stmt {
                Statement::ClassDeclaration(c) => (c, None),
                Statement::ExportNamed(n)
                    if let Some(Statement::ClassDeclaration(c)) = n.declaration =>
                {
                    (c, Some(n))
                }
                Statement::ExportDefault(d) if let ExportDefaultKind::Class(c) = d.declaration => {
                    if let Some(value) = self.lower_class(c) {
                        if let Some(id) = c.id {
                            // A named default class has a local, live binding.
                            *stmt = self.var(id, Some(value));
                            let mut specifiers = AVec::new_in(self.arena);
                            specifiers.push(ExportSpecifier {
                                span: d.span,
                                local: ModuleExportName::Ident(id),
                                exported: ModuleExportName::Ident(Ident::new(
                                    Span::DUMMY,
                                    self.names.intern("default"),
                                )),
                            });
                            default_export = Some(Statement::ExportNamed(self.arena.alloc(
                                ExportNamedDeclaration {
                                    span: d.span,
                                    declaration: None,
                                    specifiers,
                                    source: None,
                                    attributes: None,
                                },
                            )));
                        } else {
                            *stmt = Statement::ExportDefault(self.arena.alloc(
                                ExportDefaultDeclaration {
                                    span: d.span,
                                    declaration: ExportDefaultKind::Expression(value),
                                },
                            ));
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(id) = class.id
                && let Some(value) = self.lower_class(class)
            {
                // The scope pass can isolate this binding in a block wrapper.
                // If it cannot, retain lexical scope instead of leaking a var.
                let kind = if block { VarKind::Let } else { VarKind::Var };
                let decl = self.binding(id, Some(value), kind);
                *stmt = if let Some(n) = export {
                    Statement::ExportNamed(self.arena.alloc(ExportNamedDeclaration {
                        span: n.span,
                        declaration: Some(decl),
                        specifiers: AVec::new_in(self.arena),
                        source: None,
                        attributes: None,
                    }))
                } else {
                    decl
                };
            }
        }
        if let Some(export) = default_export {
            body.push(export)
        }
    }
    fn key(&self, k: PropertyKey<'a>) -> Option<Expression<'a>> {
        Some(match k {
            PropertyKey::Ident(id) => self.string(id.name),
            PropertyKey::String(s) => Expression::StringLiteral(s),
            PropertyKey::Number(n) => Expression::NumberLiteral(n),
            _ => return None,
        })
    }
    pub fn lower_class(&mut self, c: &'a Class<'a>) -> Option<Expression<'a>> {
        if !c.decorators.is_empty() {
            return None;
        }
        let mut needed = false;
        let mut slots = Vec::new();
        for member in &c.body {
            let key = match member {
                ClassMember::Method(m) if m.decorators.is_empty() && !m.computed => {
                    if c.super_class.is_some() && m.kind == MethodKind::Constructor {
                        return None;
                    }
                    if matches!(m.key, PropertyKey::Private(_)) {
                        if m.kind != MethodKind::Method {
                            return None;
                        }
                        needed |= self.features.contains(F::PrivateFields);
                    }
                    m.key
                }
                ClassMember::Property(p) if p.decorators.is_empty() && !p.computed => {
                    needed |= matches!(p.key, PropertyKey::Private(_))
                        && self.features.contains(F::ClassFields);
                    p.key
                }
                _ => return None,
            };
            if let PropertyKey::Private(id) = key {
                slots.push((id.name, self.fresh()))
            }
        }
        if !needed {
            if slots.is_empty() || !self.features.contains(F::PrivateIn) {
                return None;
            }
            let mut refs = Refs::default();
            refs.visit_class(c);
            if !refs.brand {
                return None;
            }
        }
        let span = c.span;
        let class =
            c.id.map(|i| Ident::new(Span::DUMMY, i.name))
                .unwrap_or_else(|| self.fresh());
        let mut body = AVec::new_in(self.arena);
        body.push(self.stmt(self.text("use strict")));
        for &(_, slot) in &slots {
            let helper = self.helper(RuntimeHelper::Slot);
            body.push(self.var(slot, Some(self.call(span, helper, &[]))));
        }
        let mut methods = AVec::new_in(self.arena);
        let mut instance = AVec::new_in(self.arena);
        let mut statics = AVec::new_in(self.arena);
        let mut ctor = None;
        let flag =
            |b| Expression::BooleanLiteral(self.arena.alloc(BooleanLiteral { span, value: b }));
        let slot_for = |id: Ident| slots.iter().find(|s| s.0 == id.name).map(|s| s.1);
        // Private methods are installed before the first field initializer runs.
        for member in &c.body {
            let ClassMember::Method(m) = member else {
                continue;
            };
            let home = if crate::object_method_uses_lexical_super(m.value) {
                let base = if m.is_static {
                    self.id(class)
                } else {
                    self.field(self.id(class), "prototype")
                };
                Some(self.home_reader(base))
            } else {
                None
            };
            let f = if home.is_some() || !slots.is_empty() {
                self.rewrite_function(
                    m.value,
                    &Context {
                        slots: &slots,
                        home,
                        ..Default::default()
                    },
                )?
            } else {
                m.value
            };
            if m.kind == MethodKind::Constructor {
                ctor = Some(f);
                continue;
            }
            let value = Expression::Function(f);
            if let PropertyKey::Private(id) = m.key {
                let method = self.fresh();
                body.push(self.var(method, Some(value)));
                let receiver = if m.is_static {
                    self.id(class)
                } else {
                    Expression::This(span)
                };
                let init = self.stmt(self.call(
                    span,
                    self.field(self.id(slot_for(id)?), "init"),
                    &[receiver, self.id(method), flag(true)],
                ));
                if m.is_static {
                    statics.push(init)
                } else {
                    instance.push(init)
                }
            } else {
                let kind = match m.kind {
                    MethodKind::Get => "get",
                    MethodKind::Set => "set",
                    _ => "value",
                };
                methods.push(self.array(&[
                    flag(m.is_static),
                    self.key(m.key)?,
                    self.text(kind),
                    value,
                ]));
            }
        }
        for member in &c.body {
            let ClassMember::Property(p) = member else {
                continue;
            };
            let receiver = if p.is_static {
                self.id(class)
            } else {
                Expression::This(span)
            };
            let value = self.rewrite(
                p.value
                    .unwrap_or_else(|| undefined_expression(self.arena, span)),
                &Context {
                    slots: &slots,
                    receiver: Some(receiver),
                    ..Default::default()
                },
            )?;
            let mut refs = Refs::default();
            refs.visit_expression(&value);
            if refs.home || refs.private || refs.lexical {
                return None;
            }
            let init = if let PropertyKey::Private(id) = p.key {
                self.call(
                    span,
                    self.field(self.id(slot_for(id)?), "init"),
                    &[receiver, value, flag(false)],
                )
            } else {
                super::properties::define_data(
                    self.arena,
                    self.names,
                    span,
                    receiver,
                    self.key(p.key)?,
                    value,
                )
            };
            if p.is_static {
                statics.push(self.stmt(init))
            } else {
                instance.push(self.stmt(init))
            }
        }
        let constructor = if let Some(f) = ctor {
            instance.extend_from_slice(&f.body?.statements);
            Expression::Function(self.function(f.span, &f.params, instance))
        } else if !instance.is_empty() {
            Expression::Function(self.function(span, &[], instance))
        } else {
            Expression::NullLiteral(span)
        };
        let helper = self.helper(RuntimeHelper::Class);
        let name = c.id.map_or_else(|| self.text(""), |i| self.string(i.name));
        let base = c
            .super_class
            .unwrap_or_else(|| undefined_expression(self.arena, span));
        let create = self.call(
            span,
            helper,
            &[name, base, constructor, self.array(&methods)],
        );
        body.push(self.var(class, Some(create)));
        body.extend(statics);
        body.push(self.ret(self.id(class)));
        Some(self.iife(span, body))
    }
}

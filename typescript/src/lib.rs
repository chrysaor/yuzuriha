#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::Visit;
use oxc_codegen::{Codegen, CodegenOptions, CommentOptions};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::{fmt, path::Path};

/// Byte limits for a single module. Compiler working memory is separate.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum UTF-8 source length before parsing.
    pub source_bytes: usize,
    /// Maximum emitted module length before validation and return.
    pub output_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            source_bytes: 64 * 1024,
            output_bytes: 128 * 1024,
        }
    }
}

/// Preparation failures never contain source snippets or compiler diagnostics.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[non_exhaustive]
pub enum Error {
    /// The source exceeds its byte limit.
    SourceTooLarge,
    /// The TypeScript parser or early semantic checks rejected the source.
    InvalidSource,
    /// Expected a single default async function and only local type declarations.
    InvalidEntry,
    /// The source references a module loading mechanism.
    ModuleReference,
    /// Transformation failed or emitted an unsupported JavaScript module.
    InvalidOutput,
    /// The generated code exceeds its byte limit.
    OutputTooLarge,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SourceTooLarge => "actor source exceeds the byte limit",
            Self::InvalidSource => "invalid TypeScript source",
            Self::InvalidEntry => "expected a default async function with one context parameter",
            Self::ModuleReference => "module references are unsupported",
            Self::InvalidOutput => "invalid generated actor module",
            Self::OutputTooLarge => "generated module exceeds the byte limit",
        })
    }
}
impl std::error::Error for Error {}

// Check type positions too, before erasure can hide dependencies.
#[derive(Default)]
struct References(bool);
impl<'a> Visit<'a> for References {
    fn visit_import_expression(&mut self, _: &ImportExpression<'a>) {
        self.0 = true;
    }
    fn visit_import_meta(&mut self, _: &ImportMeta) {
        self.0 = true;
    }
    fn visit_import_declaration(&mut self, _: &ImportDeclaration<'a>) {
        self.0 = true;
    }
    fn visit_ts_import_type(&mut self, _: &TSImportType<'a>) {
        self.0 = true;
    }
    fn visit_ts_import_equals_declaration(&mut self, _: &TSImportEqualsDeclaration<'a>) {
        self.0 = true;
    }
    fn visit_identifier_reference(&mut self, id: &IdentifierReference<'a>) {
        if id.name == "require" {
            self.0 = true;
        }
    }
}

fn check(program: &Program<'_>) -> Result<(), Error> {
    if program.hashbang.is_some() || !program.directives.is_empty() {
        return Err(Error::InvalidEntry);
    }
    let mut found = false;
    for stmt in &program.body {
        match stmt {
            Statement::TSInterfaceDeclaration(_) | Statement::TSTypeAliasDeclaration(_) => continue,
            Statement::ImportDeclaration(_) | Statement::TSImportEqualsDeclaration(_) => {
                return Err(Error::ModuleReference);
            }
            Statement::ExportDefaultDeclaration(export) if !found => {
                let ExportDefaultDeclarationKind::FunctionDeclaration(entry) = &export.declaration
                else {
                    return Err(Error::InvalidEntry);
                };
                let [param] = entry.params.items.as_slice() else {
                    return Err(Error::InvalidEntry);
                };
                if !entry.r#async
                    || entry.generator
                    || entry.body.is_none()
                    || entry.this_param.is_some()
                    || entry.params.rest.is_some()
                    || param.optional
                    || param.initializer.is_some()
                    || !param.decorators.is_empty()
                    || !matches!(param.pattern, BindingPattern::BindingIdentifier(_))
                {
                    return Err(Error::InvalidEntry);
                }
                found = true;
            }
            _ => return Err(Error::InvalidEntry),
        }
    }
    if !found {
        return Err(Error::InvalidEntry);
    }
    let mut refs = References::default();
    refs.visit_program(program);
    if refs.0 {
        return Err(Error::ModuleReference);
    }
    Ok(())
}

fn parse<'a>(
    arena: &'a Allocator,
    source: &'a str,
    kind: SourceType,
) -> Result<(Program<'a>, Scoping), Error> {
    let parsed = Parser::new(arena, source, kind).parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return Err(Error::InvalidSource);
    }
    check(&parsed.program)?;
    let result = SemanticBuilder::new_compiler().build(&parsed.program);
    if !result.diagnostics.is_empty() {
        return Err(Error::InvalidSource);
    }
    let scoping = result.semantic.into_scoping();
    Ok((parsed.program, scoping))
}

/// Convert one trusted actor to owned JavaScript ESM without resolving modules.
///
/// Supply a default async function with one required context identifier.
/// Local type aliases and interfaces are accepted. Limits apply to UTF-8
/// bytes and do not constrain compiler CPU, stack depth or peak memory.
pub fn prepare(source: &str, limits: Limits) -> Result<String, Error> {
    if source.len() > limits.source_bytes {
        return Err(Error::SourceTooLarge);
    }
    let js = {
        let arena = Allocator::default();
        let (mut program, scoping) = parse(&arena, source, SourceType::ts().with_module(true))?;
        let result = Transformer::new(&arena, Path::new("actor.ts"), &TransformOptions::default())
            .build_with_scoping(scoping, &mut program);
        if !result.diagnostics.is_empty() {
            return Err(Error::InvalidOutput);
        }
        Codegen::new()
            .with_options(CodegenOptions {
                comments: CommentOptions::disabled(),
                ..Default::default()
            })
            .build(&program)
            .code
    };
    if js.len() > limits.output_bytes {
        return Err(Error::OutputTooLarge);
    }
    let arena = Allocator::default();
    parse(&arena, &js, SourceType::mjs()).map_err(|_| Error::InvalidOutput)?;
    Ok(js)
}

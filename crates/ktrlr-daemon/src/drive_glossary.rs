//! `glossary.*`: the terms of this machine's Drive, from the index's terms table. A document named
//! by `doc` is read from disk, so its own fence terms are as fresh as its text.

use ktrlr_drive::glossary::{self, Layer, Scoped, Term, TermError};
use ktrlr_drive::{EntryKind, SHARED};
use ktrlr_ops::core::glossary::{
    GlossaryDefine, GlossaryDefineOut, GlossaryDefinition, GlossaryError, GlossaryList, GlossaryListOut, GlossaryMatch, GlossaryMatchOut, GlossaryTerm, LIST_LIMIT_DEFAULT, LIST_LIMIT_MAX,
    MATCH_BUDGET_DEFAULT, TermLayer,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::drive::{error, local_project, only_local, project_id, root};
use crate::{Inner, Router};

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<GlossaryList>(|inner, _, input| {
        let limit = input.limit.unwrap_or(LIST_LIMIT_DEFAULT).clamp(1, LIST_LIMIT_MAX) as usize;
        let (terms, errors) = match input.project.as_deref() {
            Some(id) => {
                let project = local_project(id)?;
                match input.source.as_deref() {
                    Some(path) if glossary::is_source(path) => {
                        let (terms, errors) = indexed(inner, &[project], None)?;
                        (terms.into_iter().filter(|t| t.path == path).collect(), errors.into_iter().filter(|e| e.path == path).collect())
                    }
                    Some(path) => indexed(inner, &[], Some((project, path)))?,
                    None => indexed(inner, &glossary::scope_projects(project), None)?,
                }
            }
            None => {
                if let Some(machine) = input.machine.as_deref() {
                    only_local(machine)?;
                }
                let projects = inner.drive_index.read(|index| index.glossary_projects()).map_err(error)?;
                let projects: Vec<&str> = projects.iter().map(String::as_str).collect();
                indexed(inner, &projects, None)?
            }
        };
        let scoped = glossary::scoped(terms);
        let truncated = scoped.len() > limit;
        Ok(GlossaryListOut {
            terms: scoped.iter().take(limit).map(|s| row(s, false)).collect(),
            errors: errors.into_iter().map(|e| GlossaryError { machine: LOCAL.to_owned(), project: project_id(&e.project), path: e.path, error: e.error }).collect(),
            machines: Vec::new(),
            truncated,
        })
    });

    router.bind_free::<GlossaryDefine>(|inner, _, input| {
        let scoped = scope(inner, input.project.as_deref(), input.machine.as_deref(), input.doc.as_deref())?.0;
        let definitions = input.terms.into_iter().map(|name| GlossaryDefinition { entries: glossary::define(&scoped, &name).into_iter().map(|s| row(s, true)).collect(), name }).collect();
        Ok(GlossaryDefineOut { definitions })
    });

    router.bind_free::<GlossaryMatch>(|inner, _, input| {
        let (scoped, body) = scope(inner, input.project.as_deref(), input.machine.as_deref(), input.doc.as_deref())?;
        let text = input.text.or(body).unwrap_or_default();
        let budget = input.budget.unwrap_or(MATCH_BUDGET_DEFAULT) as usize;
        let (found, truncated) = glossary::matches(&text, &scoped, budget);
        let terms = found.into_iter().map(|m| GlossaryTerm { found: Some(m.found), ..row(m.scoped, false) }).collect();
        Ok(GlossaryMatchOut { terms, truncated })
    });
}

/// The terms a document uses that `drive.read` adds with `terms`, within glossary.match's default budget.
pub(crate) fn document_terms(inner: &Inner, project: &str, path: &str, body: &str) -> Result<Vec<GlossaryTerm>, RpcError> {
    let (mut terms, _) = indexed(inner, &glossary::scope_projects(project), None)?;
    terms.extend(own_terms(project, path, body, 0));
    let scoped = glossary::scoped(terms);
    let (found, _) = glossary::matches(body, &scoped, MATCH_BUDGET_DEFAULT as usize);
    Ok(found.into_iter().map(|m| GlossaryTerm { found: Some(m.found), ..row(m.scoped, false) }).collect())
}

/// A document's own fence terms, unless it is a glossary file, whose terms the index already holds as its project's.
fn own_terms(project: &str, path: &str, body: &str, body_offset: u32) -> Vec<Term> {
    if glossary::is_source(path) {
        return Vec::new();
    }
    let mut terms = Vec::new();
    for fence in ktrlr_proto::glossary::fences(body) {
        let line = fence.line as u32 + body_offset;
        let entries = ktrlr_proto::glossary::parse(&fence.body).map(|g| g.entries).unwrap_or_default();
        terms.extend(entries.into_iter().map(|entry| Term { project: project.to_owned(), path: path.to_owned(), line, source: false, entry }));
    }
    terms
}

/// The terms and errors the index holds for `projects`' glossary files and `doc`'s own fences.
fn indexed(inner: &Inner, projects: &[&str], doc: Option<(&str, &str)>) -> Result<(Vec<Term>, Vec<TermError>), RpcError> {
    inner.drive_index.read(|index| Ok((index.terms(projects, doc)?, index.term_errors(projects, doc)?))).map_err(error)
}

/// The scope of a project, or of the machine's shared terms without one, and `doc`'s body when it names a Markdown document.
fn scope(inner: &Inner, project: Option<&str>, machine: Option<&str>, doc: Option<&str>) -> Result<(Vec<Scoped>, Option<String>), RpcError> {
    let project = match project {
        Some(id) => local_project(id)?,
        None => {
            if let Some(machine) = machine {
                only_local(machine)?;
            }
            SHARED
        }
    };
    let (mut terms, _) = indexed(inner, &glossary::scope_projects(project), None)?;
    let mut body = None;
    if let Some(path) = doc {
        let document = root(inner).read(project, path).map_err(crate::drive::error_at(project, path))?;
        if document.kind != EntryKind::Markdown {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{path} is not a Markdown document")));
        }
        terms.extend(own_terms(project, path, &document.body, document.body_offset));
        body = Some(document.body);
    }
    Ok((glossary::scoped(terms), body))
}

fn row(scoped: &Scoped, full: bool) -> GlossaryTerm {
    let term = &scoped.term;
    let entry = &term.entry;
    let project = project_id(&term.project);
    let slug = glossary::slug(&entry.term);
    let id = match scoped.layer {
        Layer::Doc => format!("{project}/{}#term/{slug}", term.path),
        Layer::Project | Layer::Shared => format!("{project}/term/{slug}"),
    };
    GlossaryTerm {
        id,
        machine: LOCAL.to_owned(),
        project,
        path: term.path.clone(),
        line: term.line,
        layer: match scoped.layer {
            Layer::Doc => TermLayer::Doc,
            Layer::Project => TermLayer::Project,
            Layer::Shared => TermLayer::Shared,
        },
        term: entry.term.clone(),
        aliases: entry.aliases.clone(),
        short: ktrlr_proto::glossary::short(&entry.def),
        def: full.then(|| entry.def.clone()),
        avoid: if full { entry.avoid.clone() } else { Vec::new() },
        code: if full { entry.code.clone() } else { Vec::new() },
        see: if full { entry.see.clone() } else { Vec::new() },
        definitions: scoped.definitions,
        found: None,
    }
}

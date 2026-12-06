//! The tag ops (`tag.edit`, `tag.set`, `tag.list`) on this daemon's items. The hub has already
//! sent an op on another machine's item there (`machines::route`), so every id here is local.

use ktrlr_ops::agent::tags::{TagEdit, TagKind, TagList, TagListOut, TagRow, TagSet, TagsOut};
use ktrlr_proto::RpcError;
use sessions::{ItemKind, LOCAL_MACHINE, TagChanges};

use crate::agent_sessions::{publish, session_error};
use crate::{Ctx, Router, State};

enum Change<'a> {
    Edit(TagChanges),
    Set(&'a [String]),
}

fn change(state: &mut State, kind: TagKind, id: &str, change: Change<'_>) -> Result<TagsOut, RpcError> {
    match kind {
        TagKind::Session => {
            let session = state.sessions.resolve(id).map_err(session_error)?;
            let key = (session.machine.as_str(), ItemKind::Session, session.id.as_str());
            let tags = match change {
                Change::Edit(changes) => state.sessions.edit_item_tags(key, &changes),
                Change::Set(tags) => state.sessions.set_item_tags(key, tags),
            }
            .map_err(session_error)?;
            let session = state.sessions.get(&session.id).map_err(session_error)?;
            publish(state, &session, "session.updated");
            Ok(TagsOut { kind, id: session.id, tags })
        }
    }
}

fn list(state: &State) -> Result<TagListOut, RpcError> {
    let tags = state.sessions.tag_counts().map_err(session_error)?.into_iter().map(|c| TagRow { machine: LOCAL_MACHINE.to_owned(), tag: c.tag, sessions: c.sessions }).collect();
    Ok(TagListOut { tags, machines: Vec::new() })
}

pub fn tag_handlers(router: &mut Router) {
    router.bind::<TagEdit>(|ctx: &mut Ctx, input| change(ctx.state, input.item.kind, &input.item.id, Change::Edit(TagChanges { add: input.add, remove: input.remove })));
    router.bind::<TagSet>(|ctx: &mut Ctx, input| change(ctx.state, input.item.kind, &input.item.id, Change::Set(&input.tags)));
    router.bind::<TagList>(|ctx: &mut Ctx, _| list(ctx.state));
}

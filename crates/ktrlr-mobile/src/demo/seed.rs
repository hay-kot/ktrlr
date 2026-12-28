//! What the demo holds when it starts. All of it is made up.

use super::world::{Agent, BOX, HOME, LOCAL, Session, World, now_ms, rfc3339};
use serde_json::{Value, json};

const MINUTE: i64 = 60_000;

/// A conversation written from its oldest entry to its newest, ending `ago` minutes before now.
struct Talk {
    items: Vec<Value>,
    at: i64,
}

impl Talk {
    fn ending(ago: i64) -> Talk {
        Talk { items: Vec::new(), at: now_ms() - (ago + 4) * MINUTE }
    }

    fn push(mut self, mut item: Value) -> Talk {
        self.at += MINUTE / 2;
        item["id"] = json!(format!("seed-{}", self.items.len() + 1));
        item["started_at"] = json!(self.at);
        item["ended_at"] = json!(self.at + 4_000);
        self.items.push(item);
        self
    }

    fn user(self, text: &str) -> Talk {
        self.push(json!({"kind": "user", "text": text}))
    }

    fn says(self, text: &str) -> Talk {
        self.push(json!({"kind": "assistant", "text": text}))
    }

    fn tool(self, name: &str, status: &str, input: Value, output: &str) -> Talk {
        self.push(json!({"kind": "tool", "tool": {"name": name, "status": status, "input": input, "output": output}}))
    }

    fn read(self, path: &str) -> Talk {
        self.tool("Read", "done", json!({"file_path": path}), "")
    }

    fn edit(self, path: &str, old: &str, new: &str) -> Talk {
        self.tool("Edit", "done", json!({"file_path": path, "old_string": old, "new_string": new}), "")
    }

    fn shell(self, command: &str, output: &str) -> Talk {
        self.tool("Bash", "done", json!({"command": command}), output)
    }

    /// The last call still waits: for leave to run when it has a `request`, else for its own end.
    fn pending(mut self, command: &str, request: Option<&str>) -> Talk {
        self = self.tool("Bash", if request.is_some() { "asking" } else { "running" }, json!({"command": command}), "");
        let item = self.items.last_mut().expect("a call was just pushed");
        item.as_object_mut().expect("an item is an object").remove("ended_at");
        if let Some(request) = request {
            item["tool"]["request"] = json!(request);
        }
        self
    }
}

struct Seed {
    name: &'static str,
    machine: &'static str,
    repo: &'static str,
    status: &'static str,
    ago: i64,
}

fn session(world: &mut World, seed: Seed, talk: Talk) -> String {
    let id = format!("{}/s-{}", seed.machine, world.next_id());
    let chat = seed.repo.is_empty();
    let shells = if chat { Vec::new() } else { vec![world.terminal_address(seed.machine)] };
    let mut agent = Agent::new("claude", "claude");
    agent.status = seed.status;
    agent.items = talk.items;
    if seed.status == "working" {
        agent.activity = Some("Running a command".into());
        agent.turn_started_at = Some(now_ms() - seed.ago * MINUTE);
    }
    world.sessions.push(Session {
        id: id.clone(),
        name: seed.name.into(),
        machine: seed.machine,
        kind: if chat { "chat" } else { "code" },
        stopped: false,
        repo: seed.repo.into(),
        workspace: chat.then(|| format!("{}/workspace/notes", seed.machine)),
        branch: (!chat).then(|| format!("feat/{}", seed.name)),
        agents: vec![agent],
        shells,
        updated_ms: now_ms() - seed.ago * MINUTE,
    });
    id
}

pub(super) fn world() -> World {
    let mut world = World::default();
    import_from_url(&mut world);
    pricing_page(&mut world);
    unit_conversion(&mut world);
    dark_mode(&mut world);
    image_pipeline(&mut world);
    meal_plan(&mut world);
    search_ranking(&mut world);
    super::feeds::seed(&mut world);
    let address = world.terminal_address(LOCAL);
    let cwd = format!("{HOME}/code/recipes");
    world.terminals.push(json!({"address": address, "machine": LOCAL, "state": "live", "cwd": cwd, "argv": ["/bin/zsh"], "labels": {}}));
    world
}

fn import_from_url(world: &mut World) {
    let parser = format!("{HOME}/code/recipes/src/import/parse.ts");
    let talk = Talk::ending(2)
        .user("Let people import a recipe by pasting a link. Keep the link on the recipe.")
        .read(&parser)
        .says("The parser already reads the page's recipe data. It drops the address, so I will pass it through and add a column for it.")
        .edit(
            &parser,
            "export function parseRecipe(html: string): Recipe {\n  const data = findRecipeData(html)\n  return toRecipe(data)\n}",
            "export function parseRecipe(html: string, sourceUrl: string): Recipe {\n  const data = findRecipeData(html)\n  return { ...toRecipe(data), sourceUrl }\n}",
        )
        .shell("bun test src/import", "12 pass\n0 fail")
        .says("The tests pass. The last step is the migration, which changes your local database:\n\n```sql\nALTER TABLE recipes ADD COLUMN source_url TEXT;\n```")
        .pending("bun run db:migrate", Some("migrate-1"));
    session(world, Seed { name: "import-from-url", machine: LOCAL, repo: "acme/recipes", status: "blocked", ago: 2 }, talk);
}

fn pricing_page(world: &mut World) {
    let talk = Talk::ending(6)
        .user("Build the pricing page with the three plans. Ask me which one to highlight.")
        .read(&format!("{HOME}/code/website/src/pages/index.astro"))
        .says("The page has its three cards: **Home**, **Family** and **Kitchen**. I will ask which one to highlight.")
        .pending("ktrl ask 'Which plan should the page highlight?' -o Home -o Family -o Kitchen", None);
    let id = session(world, Seed { name: "pricing-page", machine: LOCAL, repo: "acme/website", status: "working", ago: 6 }, talk);
    let option = |label: &str, description: &str| json!({"label": label, "description": description});
    let ask = format!("{LOCAL}/ask-{}", world.next_id());
    world.asks.push(json!({
        "id": ask, "machine": LOCAL, "session": id, "session_name": "pricing-page", "agent": "claude",
        "body": "The page reads best with **one** plan in the middle. Most visitors who pay today take Family.",
        "links": [{"url": "https://example.com/acme/website/pricing", "title": "The page as it is now"}],
        "questions": [{
            "id": "q1", "header": "Pricing", "question": "Which plan should the page highlight?", "other": false,
            "options": [option("Home", "One cook, free"), json!({"label": "Family", "description": "Shared lists and meal plans", "recommended": true}), option("Kitchen", "For supper clubs and classes")],
        }],
        "status": "pending", "created_at": rfc3339(now_ms() - 6 * MINUTE),
    }));
    let ask = format!("{LOCAL}/ask-{}", world.next_id());
    world.asks.push(json!({
        "id": ask, "machine": LOCAL, "session": format!("{LOCAL}/s-gone"), "session_name": "old-photos", "agent": "claude", "outlives_session": true,
        "questions": [
            {"id": "q1", "question": "What should happen to the photos nobody opened for a year?", "other": true, "options": [option("Keep them", ""), option("Make them smaller", "Saves about 60 GB"), option("Delete them", "They cannot come back")]},
            {"id": "q2", "question": "Which folders are in it?", "multi": true, "other": false, "options": [option("Recipes", ""), option("Members", ""), option("Drafts", "")]},
        ],
        "status": "pending", "created_at": rfc3339(now_ms() - 170 * MINUTE),
    }));
}

fn unit_conversion(world: &mut World) {
    let talk = Talk::ending(1)
        .user("Doubling a recipe shows \"6 teaspoons\". It should say \"2 tablespoons\".")
        .read(&format!("{HOME}/code/recipes/src/units/convert.ts"))
        .says("`scale` multiplies the amount and keeps the unit. I will move up to a larger unit when the result divides cleanly, then check every unit pair.")
        .pending("bun test src/units --rerun-each 20", None);
    session(world, Seed { name: "fix-unit-conversion", machine: LOCAL, repo: "acme/recipes", status: "working", ago: 1 }, talk);
}

fn dark_mode(world: &mut World) {
    let styles = format!("{HOME}/code/website/src/styles/theme.css");
    let talk = Talk::ending(38)
        .user("Add a dark theme that follows the system setting.")
        .read(&styles)
        .edit(&styles, ":root {\n  --page: #ffffff;\n  --ink: #1c1c1e;\n}", ":root {\n  color-scheme: light dark;\n  --page: light-dark(#ffffff, #121214);\n  --ink: light-dark(#1c1c1e, #ececee);\n}")
        .shell("bun run build", "14 pages built in 2.1s")
        .says("The site now follows the system setting.\n\n| Token | Light | Dark |\n| --- | --- | --- |\n| `--page` | `#ffffff` | `#121214` |\n| `--ink` | `#1c1c1e` | `#ececee` |\n\n- No script and no flash on load.\n- Photos keep their colours.\n\nI did not add a switch on the page. Say if you want one.");
    session(world, Seed { name: "dark-mode", machine: LOCAL, repo: "acme/website", status: "done", ago: 38 }, talk);
}

fn image_pipeline(world: &mut World) {
    let talk = Talk::ending(95)
        .user("Recipe photos are huge. Serve smaller ones.")
        .shell("du -sh public/photos", "214M\tpublic/photos")
        .says("Most photos are straight from a camera. I now make three widths of each at build time and let the browser pick. The folder a visitor downloads from is **31 MB**, down from 214 MB.");
    session(world, Seed { name: "image-pipeline", machine: BOX, repo: "acme/website", status: "idle", ago: 95 }, talk);
}

fn meal_plan(world: &mut World) {
    let talk = Talk::ending(180)
        .user("Give me five quick dinners for next week, nothing with mushrooms.")
        .says("Here is a week that shares ingredients:\n\n1. **Monday**: lemon orzo with peas\n2. **Tuesday**: black bean tacos\n3. **Wednesday**: tomato and chickpea stew\n4. **Thursday**: sesame noodles with cucumber\n5. **Friday**: sheet pan gnocchi with peppers\n\nEach takes under 30 minutes.");
    session(world, Seed { name: "meal-plan-ideas", machine: LOCAL, repo: "", status: "idle", ago: 180 }, talk);
}

fn search_ranking(world: &mut World) {
    let mut talk = Talk::ending(1_500)
        .user("Search for \"soup\" lists desserts first. Rank title matches higher.")
        .shell("rg -n \"rank\" src/search", "src/search/query.ts:18:  order by rank")
        .says("Title and method text weigh the same. I gave the title a weight of 4 and ingredients 2. Soups come first now.")
        .user("Also match plurals.");
    let unsent = talk.items.last_mut().expect("a message was just pushed");
    unsent["not_sent"] = json!({"reason": "The session stopped before the agent took it.", "text": "Also match plurals."});
    let id = session(world, Seed { name: "search-ranking", machine: LOCAL, repo: "acme/recipes", status: "idle", ago: 1_500 }, talk);
    if let Ok(session) = world.session(&id) {
        session.stopped = true;
        session.shells.clear();
    }
}

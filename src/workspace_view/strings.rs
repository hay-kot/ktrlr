//! Every word the workspace editor and its menus show. "Workspace" and "Chats"
//! are working names (plan 2026-12-05, "Naming"): they come from the two
//! constants in `sessions`, so a rename is one sweep there and here.

pub use crate::sessions::WORKSPACE_LABEL;

fn lower() -> String {
    WORKSPACE_LABEL.to_lowercase()
}

pub fn new_item() -> String {
    format!("New {}", lower())
}

pub fn edit_item() -> String {
    format!("Edit {}", lower())
}

pub fn delete_item() -> String {
    format!("Delete {}", lower())
}

pub const ADD_ITEM: &str = "Add existing folder";

pub fn add_title() -> String {
    format!("Add {}", lower())
}

pub fn external_reason() -> String {
    format!("This {} is registered from outside the workspace root, so its manifest is read-only here.", lower())
}

pub const MISSING_NOTE: &str = "Not on this machine";

pub fn delete_title() -> String {
    format!("Delete {}?", lower())
}

/// What the delete dialog says: where the folder goes and how many chats go with it.
pub fn delete_detail(name: &str, machine: &str, external: bool, chats: u64) -> String {
    if external {
        return format!("{name} is only unregistered on {machine}. Its folder and files stay where they are.");
    }
    let chats = crate::confirm::count(chats as usize, "chat");
    format!("{name}: its folder moves to the Trash on {machine} and {chats} are deleted.")
}

pub const MACHINE: &str = "Machine";
pub const PLUGIN: &str = "Plugin";
pub const DIR: &str = "Folder name";
pub const PATH: &str = "Folder path";
pub const PATH_PLACEHOLDER: &str = "/absolute/path/to/a/folder/with/agent-workspace.yaml";
pub const NAME: &str = "Name";
pub const PERMISSION: &str = "Permissions";
pub const PERMISSION_OWN: &str = "Agent's own setting";
pub const PERMISSION_OWN_ABOUT: &str = "Whatever the agent is set to on the machine that runs the chat";
pub const NO_SANDBOX: &str = "Does not run inside a sandbox.";

/// A permission level as the select names it: the daemon's word, capitalised.
pub fn permission_label(level: &str) -> String {
    let mut letters = level.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What a level lets the agent do. A level this build has no words for shows its name alone.
pub fn permission_about(level: &str) -> &'static str {
    match level {
        "ask" => "Asks before it edits files or runs commands",
        "auto" => "Edits files on its own and asks before it runs commands",
        "full" => "Runs anything without asking",
        _ => "",
    }
}

pub fn works_with(agents: &[String]) -> String {
    format!("Works with {} only.", agents.join(", "))
}

pub fn agent_gets(agent: &str, args: &[String]) -> String {
    format!("{agent} also gets {}", args.join(" "))
}
pub const MCPS: &str = "MCP servers";
pub const SKILLS: &str = "Skill packages";
pub const CONTEXT: &str = "Context";
pub const PROBLEMS: &str = "Problems";
pub const NO_MCPS: &str = "This machine has no MCP servers to pick.";
pub const NO_SKILLS: &str = "This machine has no skill packages to pick.";

pub const SAVE: &str = "Save";
pub const DISCARD: &str = "Discard";
pub const UNSAVED: &str = "Unsaved changes";
pub const SETTINGS: &str = "Settings";
pub const CHATS: &str = "Chats";
pub const CHATS_ABOUT: &str = "The chats this workspace started. A new one starts with the permissions and tools below.";
pub const NEW_CHAT: &str = "New chat";
pub const FILTER_TOOLS: &str = "Filter tools";
pub const OWN_TOOLS: &str = "Other";
pub const NO_MATCH: &str = "Nothing matches the filter.";

/// The tab of a workspace's editor: the workspace's name and what the page is.
pub fn tab_name(name: &str) -> String {
    format!("{name} {}", SETTINGS.to_lowercase())
}

/// A list's label with how many of its rows are on: `MCP servers · 1 of 3 on`.
pub fn counted(label: &str, on: usize, of: usize) -> String {
    if of == 0 { label.to_owned() } else { format!("{label} \u{b7} {on} of {of} on") }
}

pub fn danger_about(external: bool) -> String {
    if external {
        format!("Unregisters the {} here. Its folder and files stay where they are. You confirm first.", lower())
    } else {
        "Moves its folder to the Trash and deletes its chats. You confirm first.".to_owned()
    }
}
pub const SAVING: &str = "Saving\u{2026}";
pub const CREATE: &str = "Create";
pub const CREATING: &str = "Creating\u{2026}";
pub const ADD: &str = "Add";
pub const ADDING: &str = "Adding\u{2026}";
pub const RETRY: &str = "Try again";
/// The machine did not answer and the write may have applied: the retry repeats it safely, as New Session's does.
pub const RETRY_UNANSWERED: &str = "Retry";

pub const NEW_FOLDER: &str = "New folder";
pub const EXISTING_FOLDER: &str = "Existing folder";

pub const SCHEDULES: &str = "Schedules";
pub const SCHEDULES_ABOUT: &str = "Prompts it starts a chat with on its own, on a timer.";

pub const WORKSPACE_ABOUT: &str = "Its name and how much its agent may do without asking. The machine that runs a chat picks the agent.";
pub const INSTRUCTIONS: &str = "Instructions";
pub const INSTRUCTIONS_ABOUT: &str = "Standing instructions for the agent, written to the workspace's AGENTS.md.";
pub const TOOLS: &str = "Tools";
pub const TOOLS_ABOUT: &str = "The MCP servers and skill packages its agent gets.";
pub const FOLDER: &str = "Folder";
pub const FOLDER_ABOUT: &str = "A folder outside the root that already has an agent-workspace.yaml.";
pub const PROBLEMS_ABOUT: &str = "Why the manifest does not load as written. Saving rewrites the fields below.";
pub const NO_SCHEDULES: &str = "No schedules yet.";
pub const NEW_SCHEDULE: &str = "New schedule";
pub const SCHEDULE_ID: &str = "ID";
pub const SCHEDULE_ID_PLACEHOLDER: &str = "morning-review";
pub const SCHEDULE_NAME_PLACEHOLDER: &str = "Morning review";
pub const SCHEDULE_CRON: &str = "Cron";
pub const SCHEDULE_CRON_PLACEHOLDER: &str = "0 9 * * 1-5";
pub const CRON_HINT: &str = "Five fields: minute, hour, day of the month, month, day of the week.";
pub const SCHEDULE_PROMPT: &str = "Prompt";
pub const SCHEDULE_PROMPT_PLACEHOLDER: &str = "What the agent starts with when it fires";
pub const SCHEDULE_ON: &str = "On";
pub const WHEN: &str = "When";
pub const AT: &str = "At";
pub const MINUTES_PAST: &str = "Minutes past";
pub const ON_DAY: &str = "On";
pub const DAY_OF_MONTH: &str = "Day of the month";
pub const CHECKING: &str = "Checking the next times\u{2026}";
pub const NEVER_DUE: &str = "It never comes due.";
pub const MISSED_RUN: &str = "Run it once when back";
pub const MISSED_SKIP: &str = "Skip it";
pub const MISSED_RUN_ABOUT: &str = "The chat starts as soon as the daemon is back. Several missed times start one chat.";
pub const MISSED_SKIP_ABOUT: &str = "Nothing starts until the next time it comes due.";
pub const ADVANCED: &str = "Advanced";
pub const ID_FROM_NAME: &str = "Made from the name until you change it. Lowercase letters, digits and hyphens.";
pub const ID_FIXED: &str = "A saved schedule keeps its ID: its pause, switch and run history follow it.";
pub const REMOVE_SCHEDULE: &str = "Remove";
pub const ADD_SCHEDULE: &str = "Add schedule";
pub const SCHEDULES_LOADING: &str = "Loading\u{2026}";
pub const SAVE_TO_RUN: &str = "Save to start it on its timer.";
pub const NOT_SAVED: &str = "Not saved";
pub const SCHEDULE_OFF: &str = "Off";
pub const PAUSE: &str = "Pause";
pub const RESUME: &str = "Resume";
pub const RUN_NOW: &str = "Run now";
pub const STATE_PAUSED: &str = "Paused";
pub const LAST_FAILED_PREFIX: &str = "Last failed";
pub const NEEDS_NAME: &str = "Give it a name.";
pub const NEEDS_PROMPT: &str = "Write the prompt it starts with.";
pub const NEEDS_CRON: &str = "Type a cron expression.";
pub const BAD_CRON: &str = "Cron takes five fields, like 0 9 * * 1-5.";
pub const BAD_TIME: &str = "Use a time like 09:00.";
pub const BAD_MINUTE: &str = "Use a minute from 0 to 59.";
pub const BAD_DAY: &str = "Use a day from 1 to 31.";

/// A machine in a sentence: this computer, or its name.
pub fn machine_words(machine: &str) -> String {
    if machine == "local" { "this computer".to_owned() } else { machine.to_owned() }
}

pub fn if_missed(machine: &str) -> String {
    format!("If it was due while {machine} was off or asleep")
}

pub fn open_plugin(plugin: &str) -> String {
    format!("Open {plugin} in Settings")
}

pub fn run_on(machine: &str) -> String {
    format!("Run on {machine}")
}

pub fn off_on(machine: &str) -> String {
    format!("Off on {}", machine_words(machine))
}

/// The newest fire in a row's words: `Last ran 2d ago` or `Last failed 2d ago`.
pub fn last_run(ago: &str, status: &str) -> String {
    match status {
        "failed" => format!("{LAST_FAILED_PREFIX} {ago}"),
        "running" => format!("Running, started {ago}"),
        _ => format!("Last ran {ago}"),
    }
}

/// Whether the workspace's machine fires a schedule, in its row's detail line: the daemon's reason when it does not.
pub fn runs_on(machine: &str, stopped: Option<&str>) -> String {
    let machine = machine_words(machine);
    match stopped {
        Some(why) => format!("Not on {machine}: {why}"),
        None => format!("Runs on {machine}"),
    }
}

pub fn schedule_bad_id(id: &str) -> String {
    format!("Schedule IDs use lowercase letters, digits and hyphens: {id}")
}

pub fn schedule_duplicate_id(id: &str) -> String {
    format!("Two schedules share the ID {id}")
}

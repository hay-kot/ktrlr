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
pub const PRESET: &str = "Agent";
pub const COMMAND: &str = "Command";
pub const MCPS: &str = "MCP servers";
pub const SKILLS: &str = "Skill packages";
pub const CONTEXT: &str = "Context";
pub const PROBLEMS: &str = "Problems";
pub const CUSTOM: &str = "Custom";
pub const NO_MCPS: &str = "This machine has no MCP servers to pick.";
pub const NO_SKILLS: &str = "This machine has no skill packages to pick.";

pub const SAVE: &str = "Save";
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
pub const SCHEDULES_ABOUT: &str = "Prompts it runs on its own, on a cron schedule.";

pub const WORKSPACE_ABOUT: &str = "Its name and the agent a chat in it starts.";
pub const INSTRUCTIONS: &str = "Instructions";
pub const INSTRUCTIONS_ABOUT: &str = "Standing instructions for the agent, written to the workspace's AGENTS.md.";
pub const TOOLS: &str = "Tools";
pub const TOOLS_ABOUT: &str = "The MCP servers and skill packages its agent gets.";
pub const FOLDER: &str = "Folder";
pub const FOLDER_ABOUT: &str = "A folder outside the root that already has an agent-workspace.yaml.";
pub const PROBLEMS_ABOUT: &str = "Why the manifest does not load as written. Saving rewrites the fields below.";
pub const NO_SCHEDULES: &str = "No schedules yet.";
pub const SCHEDULE_ID: &str = "ID";
pub const SCHEDULE_ID_PLACEHOLDER: &str = "daily-review";
pub const SCHEDULE_NAME_PLACEHOLDER: &str = "Same as the ID";
pub const SCHEDULE_CRON: &str = "Cron";
pub const SCHEDULE_CRON_PLACEHOLDER: &str = "0 9 * * 1-5";
pub const SCHEDULE_PROMPT: &str = "Prompt";
pub const SCHEDULE_PROMPT_PLACEHOLDER: &str = "What the agent starts with when it fires";
pub const ON_MISSED: &str = "On missed";
pub const MISSED_RUN: &str = "Run";
pub const MISSED_SKIP: &str = "Skip";
pub const SCHEDULE_DISABLED: &str = "Disabled";
pub const REMOVE_SCHEDULE: &str = "Remove";
pub const ADD_SCHEDULE: &str = "Add schedule";
pub const SCHEDULE_NEEDS_ID: &str = "Every schedule needs an ID";
pub const SCHEDULES_LOADING: &str = "Loading\u{2026}";
pub const PAUSE: &str = "Pause";
pub const RESUME: &str = "Resume";
pub const RUN_NOW: &str = "Run now";
pub const RUN_HERE: &str = "Run here";
pub const STOP_HERE: &str = "Stop here";
pub const NEVER_RUN: &str = "Never run";
pub const NO_NEXT: &str = "Next: none";
pub const STATE_DISABLED: &str = "Disabled in the manifest";
pub const STATE_OFF_HERE: &str = "Off on this machine";
pub const STATE_NEW_OFF: &str = "New: off on this machine";
pub const STATE_PAUSED: &str = "Paused";

/// Whether the workspace's machine fires a schedule, in its row's detail line: the daemon's reason when it does not.
pub fn runs_on(machine: &str, stopped: Option<&str>) -> String {
    let machine = if machine == "local" { "this computer" } else { machine };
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

pub fn schedule_bad_cron(id: &str) -> String {
    format!("{id}: cron takes five fields, like 0 9 * * 1-5")
}

pub fn schedule_needs_prompt(id: &str) -> String {
    format!("{id}: give the prompt it starts with")
}

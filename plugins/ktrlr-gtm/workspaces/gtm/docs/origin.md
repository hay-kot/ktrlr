# Why ktrlr exists

Status: draft, from what Hayden said on 2026-12-05. Decided the same day: "software factory" goes in public copy, Hive is named, and the story says "I" (Hayden builds ktrlr on his own; there is no "we"). It replaces "why we forked herdr" as the public story. There are many apps for running coding agents, so the question readers ask is "why this one?", not "why a fork?". `why-fork.md` stays as internal fact notes.

## The story in Hayden's words (paraphrased)

- herdr is a great base. It is a terminal and a session manager, and it is good at that. No hard feelings, nothing wrong with it.
- I want something different: a controller built for where software work is going, which looks more like a software factory.
- Not a factory where agents build software on their own and nobody looks. A system where you feed work in, and agents pick it up: they analyse, write issues, start projects, and keep your systems growing and improving. You stay in the loop.
- That is why ktrlr has tasks, docs, schedules and agent orchestration. Each one is a piece of that system, and more pieces are coming (the inbox and feeds). Since then workflows and the inbox shipped (see the draft below).
- herdr had many of the pieces I needed to build on, so I built on it. That is the whole fork story.

## Draft for the site

> There are a lot of apps for running coding agents. Most of them are terminals with a sidebar. herdr is one of the good ones, and ktrlr is built on it.
>
> I want something a little different: a controller for a small software factory. You feed work in. Agents pick it up, look into it, write the issues, start the sessions and report back. You read, decide and steer. Nobody is shipping code they never looked at, but you are no longer the one who has to start every job.
>
> That is why ktrlr has tasks that agents can read and write, schedules that start agents on their own, agent workspaces with their own docs and tools, and one daemon that runs it all on each of your machines. Workflows already start agents or file tasks on a schedule or when something new comes in, and the inbox pulls work in from GitHub and from your own scripts. Agents write their plans to Drive, you comment on them, and the comments go straight back to the agent.
>
> Before ktrlr I built Hive, an agent workspace tool on tmux. It taught me what I wanted, and that screen scraping and tmux were the wrong base for it.
>
> herdr already had a fast native window, a terminal engine and a core that keeps terminals alive. I built on those instead of starting again. ktrlr is the layer above.

## Where it goes

- A short version on the landing page, near the herdr credit, if it reads well there. Otherwise the first blog post.
- Workflows and the inbox ship, so the draft names both (updated 2026-12-11; Hayden does not treat the inbox as experimental).

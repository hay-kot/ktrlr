# Before and after

Short rewrites that show the rules in `../SKILL.md`.

## Hype and filler

Before: "Drive is a powerful, seamless way to easily manage all of your agent's documents across every machine."

After: "Drive shows the plans, research and notes agents write, from every machine, in one tree."

## Passive and future tense

Before: "Once the comment has been saved, it will be sent to the agent."

After: "Click **Send**. The agent gets your comments as one message."

## Steps with two actions and no result

Before:

1. Open Settings and go to Machines and click Add machine, then type the host.

After:

To add a machine:

1. Open **Settings > Machines**.
2. Click **Add machine**.
3. Pick a host from your SSH config, or type how ssh reaches it, such as `box` or `demo@10.0.0.5`.

   ktrlr installs `ktrl` on the machine and shows it as **connected**.

## Placeholders

Before:

```sh
ktrl task create ... --parent-id ...
```

After: "Replace `<epic>` with the epic's id from `ktrl task list`:"

```sh
ktrl task create "Write the install page" --parent-id <epic>
```

## Link text

Before: "For more details, click [here](machines.md)."

After: "To link another computer, see [Machines](machines.md)."

## Explanation inside a task

Before: "Click **Approve**. (Approval exists because agents can write wrong memories, and in Hive we found that ...)"

After: "Click **Approve**." The reason goes in the concept page or a short "Why" line under the heading, not inside a step.

## Too many words

Before: "Memories are one of the most useful parts of ktrlr. When an agent learns something about your repo, such as how to run the tests, it can save that as a memory, and later sessions will be able to recall it so they do not have to learn it again."

After: "A memory is a short note that agents recall in later sessions. An agent saves one when it learns something about a repo, such as how to run the tests."

## Long sentence

Before: "Once you have picked the machine and the repo, ktrlr creates a new checkout for the session on that machine and starts the agent you chose in its first tab, which can take a few seconds on a remote machine."

After: "ktrlr makes a checkout on the machine and starts the agent in the first tab. On a remote machine, this takes a few seconds."

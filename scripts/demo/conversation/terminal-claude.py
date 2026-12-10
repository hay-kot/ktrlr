#!/usr/bin/env python3
"""A made-up claude for the demo home's terminal: draws a screen in the shape of claude's own TUI and
waits, so a clip that switches a session between its terminal and the Conversation View shows the same
agent both ways. A new session (`--session-id`) gets the welcome box; a resumed one (`--resume`) gets the
turns that `stream-claude.py` streams for the "ask" and "propose" messages, as they read after the
plan was approved. Nothing in it is real, and it never calls a model.

    terminal-claude.py [claude's flags]
"""
import os
import shutil
import sys
import time

DIM, BOLD, RESET = "\033[2m", "\033[1m", "\033[0m"
ORANGE, GREEN, GREY = "\033[38;5;173m", "\033[32m", "\033[38;5;245m"

TURNS = [
    ("user", "Rate limit the login route, and ask me where to keep the counts."),
    ("tool", "AskUserQuestion", "Which store should the limiter use? -> Redis"),
    ("text", "Going with **Redis**."),
    ("user", "Propose the change before you edit anything."),
    ("tool", "ExitPlanMode", "Plan approved: Rate limit the login route"),
    ("tool", "Agent", "Add the limiter middleware (running in the background)"),
    ("tool", "Agent", "Write the limit tests (running in the background)"),
    ("text", "Two subagents build it in the background: one adds the middleware, one writes the tests. I will report when both finish."),
]


def box(lines, width):
    inner = width - 4
    print(f"{ORANGE}╭{'─' * (width - 2)}╮{RESET}")
    for line, shown in lines:
        print(f"{ORANGE}│{RESET} {line}{' ' * max(0, inner - shown)} {ORANGE}│{RESET}")
    print(f"{ORANGE}╰{'─' * (width - 2)}╯{RESET}")


def bold(text):
    parts = text.split("**")
    return "".join(f"{BOLD}{p}{RESET}" if i % 2 else p for i, p in enumerate(parts))


def main():
    args = sys.argv[1:]
    width = min(shutil.get_terminal_size((100, 30)).columns, 100)
    print("\033[2J\033[H", end="")
    cwd = os.getcwd().replace(os.path.expanduser("~"), "~", 1)
    welcome = [(f"{ORANGE}✻{RESET} Welcome to {BOLD}Claude Code{RESET} {DIM}(demo){RESET}", 31), ("", 0), (f"{GREY}cwd: {cwd}{RESET}", 5 + len(cwd))]
    box(welcome, width)
    print()
    if "--resume" in args or "-r" in args:
        for turn in TURNS:
            if turn[0] == "user":
                print(f"{GREY}> {turn[1]}{RESET}\n")
            elif turn[0] == "tool":
                print(f"{GREEN}⏺{RESET} {BOLD}{turn[1]}{RESET}")
                print(f"  {GREY}⎿  {turn[2]}{RESET}\n")
            else:
                print(f"⏺ {bold(turn[1])}\n")
    box([(">", 1)], width)
    mode = "⏵⏵ accept edits on" if "--resume" in args else "? for shortcuts"
    print(f"  {DIM}{mode}{RESET}")
    # The cursor waits in the prompt box, and the app learns the agent and its state as from claude's
    # own hooks (OSC 7501), not from the python3 that draws this.
    print("\033[3A\033[5G\033]7501;state=idle:app=claude-code\033\\", end="")
    sys.stdout.flush()
    while True:
        time.sleep(3600)


if __name__ == "__main__":
    main()

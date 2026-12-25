#!/usr/bin/env python3
"""A made-up claude for QuestionUITests: draws the question menu of claude 2.1.358 (crates/ktrlr-mobile/tests/fixtures/claude-ask has the
recorded screens) and never calls a model.

    question-claude.py one|tall|several|again <folder>

"one" asks one short question. "tall" asks one whose menu fits in the terminal over the phone's keyboard and whose card does not. "several" asks three in one ask: one pick,
several picks, one pick. "again" asks one question twice, the second time a second after the first is answered. As the real one does, it reports the first question for the whole ask. After the last answer it prints GOT and the
answers and keeps its blocked report until <folder>/release exists, which stands for a hub that is slow to say that the question is answered.
"""
import base64
import os
import pathlib
import select
import shutil
import signal
import sys
import textwrap
import time
import tty

ONE = [("Style", False, "Tabs or spaces in the new files?", [("Tabs", "As in the old files"), ("Spaces", "As the formatter does")])]
TALL = [("Order", False, "Which of the open changes to the pantry search lands first?", [(f"Change {n}", f"Search index, part {n}") for n in range(1, 9)])]
SEVERAL = [
    ("Order", False, "Which lands first: the search endpoint or the catalog?", [("Endpoint first", "Ships the fix now"), ("Catalog first", "Waits on review")]),
    ("Checks", True, "Which checks should run before the merge?", [("Unit tests", "Fast"), ("UI tests", "Slow"), ("Lint", "Style only")]),
    ("Release", False, "When does it ship?", [("Today", "After the checks"), ("Monday", "With the notes")]),
]
AGAIN = [("Retry", False, "The upload failed. Try it again?", [("Retry", "Send it once more"), ("Stop", "Leave it as it is")])]
TYPE = "Type something else"
# The real one asks its model in between, which takes about this long.
BETWEEN_ASKS = 1


class Ask:
    def __init__(self, questions):
        self.questions = questions
        self.answers = [None] * len(questions)
        self.at = 0
        self.focus = 0
        self.typed = ""

    @property
    def on_review(self):
        return self.at == len(self.questions)

    def typing(self):
        return not self.on_review and not self.questions[self.at][1] and self.focus == len(self.questions[self.at][3])

    def lines(self, width):
        several = len(self.questions) > 1
        if several:
            tabs = [header + (" ✔" if self.answers[i] else "") for i, (header, _, _, _) in enumerate(self.questions)]
            yield from textwrap.wrap("  Ask  " + "   ".join(tabs + ["Submit"]), width - 1, drop_whitespace=False)
        else:
            yield f"  Ask · {self.questions[0][0]}"
        yield ""
        if self.on_review:
            for (header, _, _, _), answer in zip(self.questions, self.answers):
                yield f"  {header + ':':10}{', '.join(answer or [])}"
            yield ""
            yield "  ❯ 1. Submit answers"
            yield "    2. Cancel"
        else:
            _, multi, question, options = self.questions[self.at]
            wrapped = textwrap.wrap(question, width - 7)
            for line in wrapped:
                yield ("  │ " if len(wrapped) > 1 else "  ") + line
            for i, (label, detail) in enumerate(options + [(TYPE, "")]):
                mark = "❯" if i == self.focus else " "
                box = f"[{'✔' if label in (self.answers[self.at] or []) else ' '}] " if multi else ""
                yield f"  {mark} {i + 1}. {box}{self.typed if self.typed and label == TYPE else label}"
                for line in textwrap.wrap(detail, width - 11):
                    yield "       " + ("    " if multi else "") + line
            if multi:
                yield f"  {'❯' if self.focus > len(options) else ' '}    {'Next' if several else 'Submit'}"
        yield ""
        yield "  enter to submit · esc to cancel" if self.typing() else "  enter to select · esc to cancel"

    def answer(self, words):
        self.answers[self.at] = words
        self.at += 1
        self.focus = 0
        self.typed = ""
        return len(self.questions) == 1

    def key(self, key):
        """Takes one key; True once the ask is over."""
        if self.on_review:
            return key == "1"
        _, multi, _, options = self.questions[self.at]
        if self.typing():
            if key == "\r":
                return bool(self.typed) and self.answer([self.typed])
            if key.isprintable():
                self.typed += key
            return False
        if key == "right" and multi:
            if len(self.questions) > 1:
                self.at += 1
                self.focus = 0
            else:
                self.focus = len(options) + 1
        elif key == "\r" and multi and self.focus > len(options):
            return self.answer(self.answers[self.at])
        elif key.isdigit() and 1 <= int(key) <= len(options):
            label = options[int(key) - 1][0]
            if not multi:
                return self.answer([label])
            held = self.answers[self.at] or []
            self.answers[self.at] = [o for o, _ in options if (o in held) != (o == label)] or None
        elif key.isdigit() and int(key) == len(options) + 1 and not multi:
            self.focus = len(options)
        return False


def report(state, words=""):
    sys.stdout.write(f"\033]7501;state={state}:app=claude-code{words}\033\\")


def draw(ask):
    width, height = shutil.get_terminal_size()
    lines = ["─" * width, *ask.lines(width)]
    sys.stdout.write("\033[2J\033[H" + "\r\n".join(lines[-height:]))
    sys.stdout.flush()


def keys(text):
    text = text.replace("\033[200~", "").replace("\033[201~", "")
    while text:
        if text.startswith(("\033[C", "\033OC")):
            yield "right"
            text = text[3:]
        else:
            yield text[0]
            text = text[1:]


def main():
    ask = Ask({"one": ONE, "tall": TALL, "several": SEVERAL, "again": AGAIN}[sys.argv[1]])
    rounds = [Ask(AGAIN)] if sys.argv[1] == "again" else []
    given = []
    release = pathlib.Path(sys.argv[2]) / "release"
    tty.setraw(0)
    wake, woken = os.pipe()
    os.set_blocking(woken, False)
    signal.signal(signal.SIGWINCH, lambda *_: None)
    signal.set_wakeup_fd(woken)
    sys.stdout.write("\033[?2004h")
    _, _, question, options = ask.questions[0]
    report("blocked", ":kind=question:msg=" + base64.b64encode(f"answer: {question} ({' · '.join(label for label, _ in options)})".encode()).decode())
    over = False
    while not over:
        draw(ask)
        ready, _, _ = select.select([0, wake], [], [])
        if wake in ready:
            os.read(wake, 64)
        if 0 in ready:
            over = any([ask.key(key) for key in keys(os.read(0, 4096).decode())])
        if over:
            given += ask.answers
            if rounds:
                print("\033[2J\033[HWorking", end="\r\n", flush=True)
                time.sleep(BETWEEN_ASKS)
                ask, over = rounds.pop(), False
    print("\033[2J\033[HGOT " + "; ".join(", ".join(a or []) for a in given), end="\r\n", flush=True)
    while not release.exists():
        select.select([wake], [], [], 0.2)
    report("done")
    sys.stdout.flush()
    while True:
        signal.pause()


main()

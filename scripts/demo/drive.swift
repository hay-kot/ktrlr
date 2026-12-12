// Plays a demo steps file against a real window with real input (CGEvent):
// eased cursor moves, clicks, drags, keys and typed text, so a screen recording
// shows a real cursor, hover states and drag selections.
//
//   swift scripts/demo/drive.swift <steps.json> <pid> <events.jsonl>
//
// Step points are in the window's points from its top-left corner, or the name
// of a point in the file's "targets", so a new layout means one table to fix.
// Steps: move, click, right-click, drag, key, type, wait, and run (a shell
// command, for what the scene's agents do; "background": true does not wait).
// Any step may carry "pause" (seconds after it), and "frame" or "zoom" for
// scripts/demo/zoom. The script writes one JSON line per step with its time
// from the start; the first line has the wall-clock epoch and window size.
// It owns the real mouse while it runs, so it stops at once when a person takes
// it back: the cursor is not where it last put it, another app is in front, or
// another window covers the target. It brings the target app to the front
// itself at the start, without a click.
import Cocoa
import CoreGraphics

struct Fail: Error { let why: String }

let args = CommandLine.arguments
let checkOnly = args.count == 3 && args[1] == "--check"
guard checkOnly || (args.count == 4 && Int32(args[2]) != nil) else {
    FileHandle.standardError.write("usage: drive.swift <steps.json> <pid> <events.jsonl>\n       drive.swift --check <steps.json>\n".data(using: .utf8)!)
    exit(2)
}
let doc = try! JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: args[checkOnly ? 2 : 1]))) as! [String: Any]
let steps = doc["steps"] as! [[String: Any]]
let targets = doc["targets"] as? [String: [Double]] ?? [:]
let pid = checkOnly ? 0 : Int32(args[2])!
let start = Date()
// Everything must end well inside a minute: a stuck run holds the person's mouse.
let deadline = start.addingTimeInterval(Double(doc["max_seconds"] as? Double ?? 55))

// The largest one: while a window is captured, macOS 26 puts a small window of
// the same app over its controls, and it can come first in the list.
func windowBounds() throws -> CGRect {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
    let mine = list.filter { ($0[kCGWindowOwnerPID as String] as? Int32) == pid && ($0[kCGWindowLayer as String] as? Int) == 0 }
        .compactMap { $0[kCGWindowBounds as String].flatMap { CGRect(dictionaryRepresentation: $0 as! CFDictionary) } }
    guard let r = mine.max(by: { $0.width * $0.height < $1.width * $1.height }) else { throw Fail(why: "no on-screen window of pid \(pid)") }
    return r
}

/// The pid of the topmost normal window at a screen point.
func ownerAt(_ p: CGPoint) -> Int32? {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
    for w in list where (w[kCGWindowLayer as String] as? Int) == 0 {
        if let b = w[kCGWindowBounds as String], let r = CGRect(dictionaryRepresentation: b as! CFDictionary), r.contains(p) {
            return w[kCGWindowOwnerPID as String] as? Int32
        }
    }
    return nil
}

var cursor = CGEvent(source: nil)!.location
// The window server can still be a few moves behind the last posted events, so
// the real cursor may be anywhere on the path through the last few points.
var trail = [cursor]
var held = false

func check(_ target: CGPoint? = nil) throws {
    if Date() > deadline { throw Fail(why: "ran past the time limit") }
    let now = CGEvent(source: nil)!.location
    let off = zip(trail, trail.dropFirst()).map { distance(now, toSegment: $0, $1) }.min() ?? hypot(now.x - cursor.x, now.y - cursor.y)
    if off > 3 { throw Fail(why: "the cursor moved to \(now), not \(cursor): someone else has the mouse") }
    // NSWorkspace updates frontmostApplication from run loop notifications; a
    // script that never runs its loop reads the app that was in front at launch.
    RunLoop.current.run(until: Date())
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    if front != pid { throw Fail(why: "app \(front ?? -1) is in front, not \(pid)") }
    if let t = target, ownerAt(t) != pid { throw Fail(why: "another window covers \(t)") }
}

func post(_ type: CGEventType, _ p: CGPoint, button: CGMouseButton = .left, clicks: Int64 = 1) {
    let e = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: p, mouseButton: button)!
    e.setIntegerValueField(.mouseEventClickState, value: clicks)
    e.post(tap: .cghidEventTap)
    trail = Array((trail + [p]).suffix(4))
    cursor = p
}

func distance(_ p: CGPoint, toSegment a: CGPoint, _ b: CGPoint) -> CGFloat {
    let d = CGPoint(x: b.x - a.x, y: b.y - a.y)
    let len2 = d.x * d.x + d.y * d.y
    let t = len2 == 0 ? 0 : max(0, min(1, ((p.x - a.x) * d.x + (p.y - a.y) * d.y) / len2))
    return hypot(p.x - (a.x + d.x * t), p.y - (a.y + d.y * t))
}

/// Every problem a steps file has that would stop it halfway, found before the mouse moves.
func problems() -> [String] {
    var found: [String] = []
    let point = { (v: Any?, what: String, i: Int) in
        if let name = v as? String { if targets[name] == nil { found.append("step \(i + 1): no target named \(name)") } }
        else if (v as? [Double])?.count != 2 { found.append("step \(i + 1): \(what) must be [x, y] or a target name") }
    }
    for (i, s) in steps.enumerated() {
        switch s["do"] as? String ?? "" {
        case "move", "click", "right-click": point(s["at"], "at", i)
        case "drag": point(s["from"], "from", i); point(s["to"], "to", i)
        case "key":
            guard let keys = s["keys"] as? [String], let last = keys.last else { found.append("step \(i + 1): key needs keys"); continue }
            if keyCodes[last.lowercased()] == nil { found.append("step \(i + 1): no key code for \(last)") }
            for m in keys.dropLast() where !["cmd", "shift", "alt", "option", "ctrl"].contains(m.lowercased()) { found.append("step \(i + 1): unknown modifier \(m)") }
        case "type": if s["text"] as? String == nil { found.append("step \(i + 1): type needs text") }
        case "run": if s["cmd"] as? String == nil { found.append("step \(i + 1): run needs cmd") }
        case "wait": if s["seconds"] as? Double == nil { found.append("step \(i + 1): wait needs seconds") }
        default: found.append("step \(i + 1): unknown step \(s["do"] ?? "nothing")")
        }
    }
    return found
}

func ease(_ t: Double) -> Double { t < 0.5 ? 4 * t * t * t : 1 - pow(-2 * t + 2, 3) / 2 }

/// Glides along a slight arc, as a hand does, at 120 events a second.
func glide(to end: CGPoint, seconds: Double? = nil, dragging: Bool = false) throws {
    let from = cursor
    let dist = hypot(end.x - from.x, end.y - from.y)
    if dist < 1 { return }
    let secs = seconds ?? min(1.1, 0.3 + dist / 1400)
    let n = max(2, Int(secs * 120))
    let bow = dragging ? 0 : min(40, dist * 0.08)
    let normal = CGPoint(x: -(end.y - from.y) / dist, y: (end.x - from.x) / dist)
    for i in 1...n {
        try check()
        let t = ease(Double(i) / Double(n))
        let lift = sin(Double.pi * t) * bow
        let p = CGPoint(x: from.x + (end.x - from.x) * t + normal.x * lift, y: from.y + (end.y - from.y) * t + normal.y * lift)
        post(dragging ? .leftMouseDragged : .mouseMoved, p)
        usleep(useconds_t(1_000_000 * secs / Double(n)))
    }
}

// US ANSI key codes: shortcuts name keys, typed text goes through "type".
let keyCodes: [String: CGKeyCode] = [
    "enter": 36, "return": 36, "escape": 53, "tab": 48, "space": 49, "backspace": 51, "delete": 117,
    "left": 123, "right": 124, "down": 125, "up": 126,
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14,
    "r": 15, "y": 16, "t": 17, "o": 31, "u": 32, "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46,
    "1": 18, "2": 19, "3": 20, "4": 21, "5": 23, "6": 22, "7": 26, "8": 28, "9": 25, "0": 29,
]
func key(_ name: String, _ mods: [String]) throws {
    try check()
    guard let code = keyCodes[name.lowercased()] else { throw Fail(why: "no key code for \(name)") }
    var flags = CGEventFlags()
    for m in mods {
        switch m.lowercased() {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt", "option": flags.insert(.maskAlternate)
        case "ctrl": flags.insert(.maskControl)
        default: throw Fail(why: "unknown modifier \(m)")
        }
    }
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)!
        e.flags = flags
        e.post(tap: .cghidEventTap)
        usleep(30_000)
    }
}

func type(_ text: String, perChar: Double) throws {
    for ch in text {
        try check()
        let units = Array(String(ch).utf16)
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)!
            e.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
            e.post(tap: .cghidEventTap)
        }
        // A little unevenness reads as typing, not a paste.
        usleep(useconds_t(1_000_000 * perChar * Double.random(in: 0.6...1.4)))
    }
}

func record(_ step: [String: Any], _ at: CGPoint? = nil, _ to: CGPoint? = nil, _ win: CGRect, dur: Double? = nil) {
    var line: [String: Any] = ["t": (Date().timeIntervalSince(start) * 1000).rounded() / 1000, "do": step["do"]!]
    if let a = at { line["at"] = [a.x - win.minX, a.y - win.minY] }
    if let b = to { line["to"] = [b.x - win.minX, b.y - win.minY] }
    if let d = dur { line["dur"] = (d * 1000).rounded() / 1000 }
    for key in ["keys", "label", "frame", "zoom", "epoch", "window"] { if let v = step[key] { line[key] = v } }
    log.write(try! JSONSerialization.data(withJSONObject: line))
    log.write("\n".data(using: .utf8)!)
}

// Top-level code runs in file order: this needs keyCodes, defined above.
let found = problems()
if !found.isEmpty {
    FileHandle.standardError.write(("drive: the steps file has problems:\n" + found.map { "  \($0)" }.joined(separator: "\n") + "\n").data(using: .utf8)!)
    exit(2)
}
if checkOnly {
    print("ok: \(steps.count) steps")
    exit(0)
}
FileManager.default.createFile(atPath: args[3], contents: nil)
let log = FileHandle(forWritingAtPath: args[3])!

do {
    // Bring the target app forward, never by clicking: a click could land on another app's window.
    NSRunningApplication(processIdentifier: pid)?.activate()
    for _ in 0..<40 where NSWorkspace.shared.frontmostApplication?.processIdentifier != pid { RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05)) }
    usleep(300_000)
    let win = try windowBounds()
    let window = { (p: Any?) throws -> CGPoint in
        let a: [Double]
        if let name = p as? String {
            guard let t = targets[name] else { throw Fail(why: "no target named \(name)") }
            a = t
        } else if let v = p as? [Double] {
            a = v
        } else {
            throw Fail(why: "a step point must be [x, y] or a target name")
        }
        return CGPoint(x: win.minX + a[0], y: win.minY + a[1])
    }
    try check()
    record(["do": "start", "epoch": start.timeIntervalSince1970, "window": [win.width, win.height]], cursor, nil, win)
    for step in steps {
        let kind = step["do"] as! String
        switch kind {
        case "wait":
            usleep(useconds_t(1_000_000 * (step["seconds"] as! Double)))
            try check()
        case "move":
            let p = try window(step["at"])
            try check(p)
            try glide(to: p, seconds: step["seconds"] as? Double)
            record(step, p, nil, win)
        case "click", "right-click":
            let p = try window(step["at"])
            try check(p)
            try glide(to: p, seconds: step["seconds"] as? Double)
            usleep(120_000)
            record(step, p, nil, win)
            let right = kind == "right-click"
            post(right ? .rightMouseDown : .leftMouseDown, p, button: right ? .right : .left)
            usleep(70_000)
            post(right ? .rightMouseUp : .leftMouseUp, p, button: right ? .right : .left)
        case "drag":
            let a = try window(step["from"]), b = try window(step["to"])
            try check(a); try check(b)
            try glide(to: a)
            usleep(150_000)
            let secs = step["seconds"] as? Double ?? 0.9
            record(step, a, b, win, dur: secs + 0.2)
            post(.leftMouseDown, a); held = true
            usleep(80_000)
            try glide(to: b, seconds: secs, dragging: true)
            usleep(100_000)
            post(.leftMouseUp, b); held = false
        case "key":
            record(step, nil, nil, win)
            let keys = step["keys"] as! [String]
            try key(keys.last!, Array(keys.dropLast()))
        case "type":
            let text = step["text"] as! String
            let perChar = step["per_char"] as? Double ?? 0.055
            record(step, nil, nil, win, dur: Double(text.count) * perChar)
            try type(text, perChar: perChar)
        case "run":
            record(step, nil, nil, win)
            let task = Process()
            task.executableURL = URL(fileURLWithPath: "/bin/sh")
            task.arguments = ["-c", step["cmd"] as! String]
            try task.run()
            if !(step["background"] as? Bool ?? false) {
                task.waitUntilExit()
                if task.terminationStatus != 0 { throw Fail(why: "run step failed (\(task.terminationStatus)): \(step["cmd"]!)") }
            }
            try check()
        default:
            throw Fail(why: "unknown step \(kind)")
        }
        if let pause = step["pause"] as? Double { usleep(useconds_t(1_000_000 * pause)) }
    }
    record(["do": "end"], cursor, nil, win)
    print("done in \(String(format: "%.1f", Date().timeIntervalSince(start))) s")
} catch let f as Fail {
    if held { post(.leftMouseUp, cursor) }
    FileHandle.standardError.write("drive: stopped: \(f.why)\n".data(using: .utf8)!)
    exit(1)
}

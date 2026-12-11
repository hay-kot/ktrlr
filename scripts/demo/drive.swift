// Plays a demo steps file against a real window with real input (CGEvent):
// eased cursor moves, clicks, drags, keys and typed text, so a screen recording
// shows a real cursor, hover states and drag selections.
//
//   swift scripts/demo/drive.swift <steps.json> <pid> <events.jsonl>
//
// Step points are in the window's points from its top-left corner. The script
// writes one JSON line per step with its time from the start, for a zoom pass.
// It owns the real mouse while it runs, so it stops at once when a person takes
// it back: the cursor is not where it last put it, another app is in front, or
// another window covers the target. It brings the target app to the front
// itself at the start, without a click.
import Cocoa
import CoreGraphics

struct Fail: Error { let why: String }

let args = CommandLine.arguments
guard args.count == 4, let pid = Int32(args[2]) else {
    FileHandle.standardError.write("usage: drive.swift <steps.json> <pid> <events.jsonl>\n".data(using: .utf8)!)
    exit(2)
}
let doc = try! JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: args[1]))) as! [String: Any]
let steps = doc["steps"] as! [[String: Any]]
FileManager.default.createFile(atPath: args[3], contents: nil)
let log = FileHandle(forWritingAtPath: args[3])!
let start = Date()
// Everything must end well inside a minute: a stuck run holds the person's mouse.
let deadline = start.addingTimeInterval(Double(doc["max_seconds"] as? Double ?? 55))

func windowBounds() throws -> CGRect {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
    for w in list where (w[kCGWindowOwnerPID as String] as? Int32) == pid && (w[kCGWindowLayer as String] as? Int) == 0 {
        if let b = w[kCGWindowBounds as String], let r = CGRect(dictionaryRepresentation: b as! CFDictionary) { return r }
    }
    throw Fail(why: "no on-screen window of pid \(pid)")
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
var held = false

func check(_ target: CGPoint? = nil) throws {
    if Date() > deadline { throw Fail(why: "ran past the time limit") }
    let now = CGEvent(source: nil)!.location
    if hypot(now.x - cursor.x, now.y - cursor.y) > 3 { throw Fail(why: "the cursor moved to \(now), not \(cursor): someone else has the mouse") }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    if front != pid { throw Fail(why: "app \(front ?? -1) is in front, not \(pid)") }
    if let t = target, ownerAt(t) != pid { throw Fail(why: "another window covers \(t)") }
}

func post(_ type: CGEventType, _ p: CGPoint, button: CGMouseButton = .left, clicks: Int64 = 1) {
    let e = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: p, mouseButton: button)!
    e.setIntegerValueField(.mouseEventClickState, value: clicks)
    e.post(tap: .cghidEventTap)
    cursor = p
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

let keyCodes: [String: CGKeyCode] = ["enter": 36, "return": 36, "escape": 53, "tab": 48, "space": 49, "c": 8, "backspace": 51]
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

func record(_ step: [String: Any], _ at: CGPoint? = nil, _ to: CGPoint? = nil, _ win: CGRect) {
    var line: [String: Any] = ["t": (Date().timeIntervalSince(start) * 1000).rounded() / 1000, "do": step["do"]!]
    if let a = at { line["at"] = [a.x - win.minX, a.y - win.minY] }
    if let b = to { line["to"] = [b.x - win.minX, b.y - win.minY] }
    if let k = step["keys"] { line["keys"] = k }
    if let s = step["label"] { line["label"] = s }
    log.write(try! JSONSerialization.data(withJSONObject: line))
    log.write("\n".data(using: .utf8)!)
}

do {
    // Bring the target app forward, never by clicking: a click could land on another app's window.
    NSRunningApplication(processIdentifier: pid)?.activate()
    for _ in 0..<40 where NSWorkspace.shared.frontmostApplication?.processIdentifier != pid { usleep(50_000) }
    usleep(300_000)
    let win = try windowBounds()
    let window = { (p: Any?) -> CGPoint in
        let a = p as! [Double]
        return CGPoint(x: win.minX + a[0], y: win.minY + a[1])
    }
    try check()
    record(["do": "start"], cursor, nil, win)
    for step in steps {
        let kind = step["do"] as! String
        switch kind {
        case "wait":
            usleep(useconds_t(1_000_000 * (step["seconds"] as! Double)))
            try check()
        case "move":
            let p = window(step["at"])
            try check(p)
            try glide(to: p, seconds: step["seconds"] as? Double)
            record(step, p, nil, win)
        case "click":
            let p = window(step["at"])
            try check(p)
            try glide(to: p, seconds: step["seconds"] as? Double)
            usleep(120_000)
            record(step, p, nil, win)
            post(.leftMouseDown, p); usleep(70_000); post(.leftMouseUp, p)
        case "drag":
            let a = window(step["from"]), b = window(step["to"])
            try check(a); try check(b)
            try glide(to: a)
            usleep(150_000)
            record(step, a, b, win)
            post(.leftMouseDown, a); held = true
            usleep(80_000)
            try glide(to: b, seconds: step["seconds"] as? Double ?? 0.9, dragging: true)
            usleep(100_000)
            post(.leftMouseUp, b); held = false
        case "key":
            record(step, nil, nil, win)
            let keys = step["keys"] as! [String]
            try key(keys.last!, Array(keys.dropLast()))
        case "type":
            record(step, nil, nil, win)
            try type(step["text"] as! String, perChar: step["per_char"] as? Double ?? 0.055)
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

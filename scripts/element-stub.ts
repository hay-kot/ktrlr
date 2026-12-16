// A fake element for tests that render a mod without a window: it keeps its children and the last arguments of every other call.
export class Element {
  nodes: Element[] = [];
  calls: Record<string, unknown[]> = {};
  findById(id: string): Element | undefined {
    if (this.calls.id?.[0] === id) return this;
    for (const child of this.nodes) {
      const found = child?.findById?.(id);
      if (found) return found;
    }
  }
  ids(prefix: string): string[] {
    const own = typeof this.calls.id?.[0] === "string" && (this.calls.id[0] as string).startsWith(prefix) ? [this.calls.id[0] as string] : [];
    return [...own, ...this.nodes.flatMap((child) => child?.ids?.(prefix) ?? [])];
  }
  text(): string {
    return this.nodes.map((n) => (typeof n === "string" ? n : n?.text?.() ?? "")).join(" ");
  }
  constructor() {
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? Reflect.get(target, key) : (...args: unknown[]) => {
        if (key === "child" || key === "content") target.nodes.push(args[0] as Element);
        else if (key === "children") target.nodes.push(...(args[0] as Element[]));
        else if (key === "when") { if (args[0]) (args[1] as (el: Element) => void)(proxy); }
        // One handler per button: a tab listens to left, middle and right.
        else if (key === "on_mouse_down") target.calls[`on_mouse_down:${args[0]}`] = args.slice(1);
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}

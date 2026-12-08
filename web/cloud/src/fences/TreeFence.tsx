import { Show, createMemo } from "solid-js";
import { type FileNode, type TreeData, type TreeStatus, buildFileTree } from "./data";
import { FenceTree, type FenceTreeItem } from "./FenceTree";

interface TreeItem extends FenceTreeItem {
  node: FileNode;
  children: TreeItem[];
}

const LETTERS: Record<TreeStatus, string> = {
  added: "A",
  modified: "M",
  deleted: "D",
  renamed: "R",
};

function toItem(node: FileNode): TreeItem {
  return { id: node.path, node, children: node.children.map(toItem) };
}

export function TreeFence(props: {
  data: TreeData;
  /** Returns an href for a path that names a document. The parent handles the click. */
  linkFor?: (path: string) => string | undefined;
}) {
  const items = createMemo(() => buildFileTree(props.data).map(toItem));

  const counts = createMemo(() => {
    const count = { added: 0, modified: 0, deleted: 0 };
    for (const file of props.data.files) {
      if (file.status === "added") count.added++;
      else if (file.status === "deleted") count.deleted++;
      else if (file.status === "modified" || file.status === "renamed") count.modified++;
    }
    return count;
  });

  const title = () => {
    const n = props.data.files.length;
    return `${n} ${n === 1 ? "file" : "files"}`;
  };

  return (
    <section class="fence fence-tree">
      <header class="fence-head">
        <span class="fence-kind">Files</span>
        <span class="fence-title">{title()}</span>
        <span class="fence-meta">
          <Show when={counts().added}>
            <span class="tree-count is-added">+{counts().added}</span>
          </Show>
          <Show when={counts().modified}>
            <span class="tree-count is-modified">~{counts().modified}</span>
          </Show>
          <Show when={counts().deleted}>
            <span class="tree-count is-deleted">-{counts().deleted}</span>
          </Show>
        </span>
      </header>
      <div class="fence-body">
        <FenceTree
          items={items()}
          label="Files"
          row={(item) => {
            const { node } = item;
            const href = node.kind === "file" ? props.linkFor?.(node.path) : undefined;
            const status = node.file?.status;
            return (
              <>
                <span class={`tree-status is-${status ?? "none"}`}>
                  {status ? LETTERS[status] : ""}
                </span>
                <Show
                  when={href}
                  fallback={
                    <span
                      class={{
                        "tree-name": true,
                        "is-dir": node.kind === "dir",
                        "is-deleted": status === "deleted",
                      }}
                    >
                      {node.name}
                      {node.kind === "dir" ? "/" : ""}
                    </span>
                  }
                >
                  <a class="tree-name is-link" href={href}>
                    {node.name}
                  </a>
                </Show>
                <Show when={node.file?.from}>
                  <span class="tree-note">from {node.file?.from}</span>
                </Show>
                <Show when={node.file?.note}>
                  <span class="tree-note">{node.file?.note}</span>
                </Show>
              </>
            );
          }}
        />
      </div>
    </section>
  );
}

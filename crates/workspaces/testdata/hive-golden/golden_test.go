package agentws

// Copied into Hive's agentws package by regen.sh, never built from here. It
// runs Hive's own Generate over each ktrlr fixture and writes the result as a
// tree file (the format is documented in tests/support/tree.rs).

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"testing"

	"github.com/colonyops/hive/cmd/desktop/internal/app/mcpcatalog"
)

const (
	goldenTreeHeader   = "ktrlr-tree 1"
	goldenWorkspaceDir = "ws"
	goldenStep2Dir     = "step2"
)

type goldenNode struct {
	dir  bool
	mode os.FileMode
	data []byte
}

func packTree(t *testing.T, root string) map[string]goldenNode {
	t.Helper()
	tree := map[string]goldenNode{}
	err := filepath.WalkDir(root, func(path string, d os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if path == root {
			return nil
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		if strings.Contains(rel, "\n") {
			return fmt.Errorf("a newline in %q does not fit the tree format", rel)
		}
		info, err := os.Lstat(path)
		if err != nil {
			return err
		}
		mode := info.Mode().Perm()
		switch {
		case info.IsDir():
			tree[rel] = goldenNode{dir: true, mode: mode}
		case info.Mode().IsRegular():
			data, err := os.ReadFile(path)
			if err != nil {
				return err
			}
			tree[rel] = goldenNode{mode: mode, data: data}
		default:
			return fmt.Errorf("%s is neither a file nor a directory", rel)
		}
		return nil
	})
	if err != nil {
		t.Fatalf("pack %s: %v", root, err)
	}
	return tree
}

func sortedPaths(tree map[string]goldenNode) []string {
	paths := make([]string, 0, len(tree))
	for p := range tree {
		paths = append(paths, p)
	}
	sort.Strings(paths) // bytewise, like Rust's String ordering
	return paths
}

func encodeTree(tree map[string]goldenNode) []byte {
	var out bytes.Buffer
	out.WriteString(goldenTreeHeader + "\n")
	for _, p := range sortedPaths(tree) {
		e := tree[p]
		if e.dir {
			fmt.Fprintf(&out, "dir %s %o\n", p, e.mode)
			continue
		}
		fmt.Fprintf(&out, "file %s %o %d\n", p, e.mode, len(e.data))
		out.Write(e.data)
		out.WriteByte('\n')
	}
	return out.Bytes()
}

func decodeTree(t *testing.T, raw []byte) map[string]goldenNode {
	t.Helper()
	tree := map[string]goldenNode{}
	line := func() string {
		i := bytes.IndexByte(raw, '\n')
		if i < 0 {
			t.Fatalf("tree file: record without a line end")
		}
		s := string(raw[:i])
		raw = raw[i+1:]
		return s
	}
	if h := line(); h != goldenTreeHeader {
		t.Fatalf("tree file: unknown header %q", h)
	}
	for len(raw) > 0 {
		rec := line()
		kind, fields, _ := strings.Cut(rec, " ")
		switch kind {
		case "dir":
			i := strings.LastIndex(fields, " ")
			mode, err := strconv.ParseUint(fields[i+1:], 8, 32)
			if i < 0 || err != nil {
				t.Fatalf("tree file: bad record %q", rec)
			}
			tree[fields[:i]] = goldenNode{dir: true, mode: os.FileMode(mode)}
		case "file":
			parts := strings.Split(fields, " ")
			if len(parts) < 3 {
				t.Fatalf("tree file: bad record %q", rec)
			}
			n, err1 := strconv.Atoi(parts[len(parts)-1])
			mode, err2 := strconv.ParseUint(parts[len(parts)-2], 8, 32)
			if err1 != nil || err2 != nil || len(raw) < n+1 || raw[n] != '\n' {
				t.Fatalf("tree file: bad record %q", rec)
			}
			path := strings.Join(parts[:len(parts)-2], " ")
			tree[path] = goldenNode{mode: os.FileMode(mode), data: append([]byte(nil), raw[:n]...)}
			raw = raw[n+1:]
		default:
			t.Fatalf("tree file: unknown record %q", rec)
		}
	}
	return tree
}

// unpackTree sets modes exactly with Chmod, so the umask does not change what
// a fixture starts from.
func unpackTree(t *testing.T, tree map[string]goldenNode, root string) {
	t.Helper()
	paths := sortedPaths(tree)
	for _, p := range paths {
		target := filepath.Join(root, filepath.FromSlash(p))
		e := tree[p]
		if e.dir {
			if err := os.MkdirAll(target, 0o700); err != nil {
				t.Fatal(err)
			}
			continue
		}
		if err := os.MkdirAll(filepath.Dir(target), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(target, e.data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for i := len(paths) - 1; i >= 0; i-- {
		if err := os.Chmod(filepath.Join(root, filepath.FromSlash(paths[i])), tree[paths[i]].mode); err != nil {
			t.Fatal(err)
		}
	}
}

func splitStep2(tree map[string]goldenNode) (base, overlay map[string]goldenNode) {
	base, overlay = map[string]goldenNode{}, map[string]goldenNode{}
	for p, e := range tree {
		switch {
		case p == goldenStep2Dir:
		case strings.HasPrefix(p, goldenStep2Dir+"/"):
			overlay[strings.TrimPrefix(p, goldenStep2Dir+"/")] = e
		default:
			base[p] = e
		}
	}
	return base, overlay
}

// inboundMapping turns a ktrlr fixture into input Hive's loaders accept.
// Hive reads manifest version 6 where ktrlr has version 1, and Hive's list of
// installed skills is .hive-installed where ktrlr's is .ktrlr-installed.
func inboundMapping(t *testing.T, tree map[string]goldenNode) {
	t.Helper()
	for p, e := range tree {
		switch {
		case !e.dir && filepath.Base(p) == manifestFileName:
			if !bytes.Contains(e.data, []byte("version: 1\n")) {
				t.Fatalf("%s: the manifest must hold \"version: 1\"", p)
			}
			e.data = bytes.Replace(e.data, []byte("version: 1\n"), []byte("version: 6\n"), 1)
			tree[p] = e
		case filepath.Base(p) == ".ktrlr-installed":
			renamed := filepath.ToSlash(filepath.Join(filepath.Dir(p), installedListName))
			tree[renamed] = e
			delete(tree, p)
		}
	}
}

const (
	hiveLine1      = "<!-- Hive Desktop writes this file every time the workspace opens. Edits here are replaced: change AGENTS.md, or the workspace's context in Hive, instead. -->"
	ktrlrLine1     = "<!-- ktrlr writes this file every time the workspace opens. Edits here are replaced: change AGENTS.md, or the workspace's context in ktrlr, instead. -->"
	hiveLine5Tail  = " agent workspace: a directory Hive Desktop"
	ktrlrLine5Tail = " agent workspace: a directory ktrlr"
)

// outboundMapping turns Hive's output into what the ktrlr port renders: the
// manifest's version (undoing the inbound change), the installed list's name, and the two framing lines of AGENTS.gen.md that name
// the product. Both lines are replaced whole and by position, so a name or a
// context that says "Hive" is left alone.
func outboundMapping(t *testing.T, tree map[string]goldenNode) {
	t.Helper()
	for p, e := range tree {
		if !e.dir && p == manifestFileName {
			e.data = bytes.Replace(e.data, []byte("version: 6\n"), []byte("version: 1\n"), 1)
			tree[p] = e
		}
		if !e.dir && filepath.Base(p) == installedListName {
			renamed := filepath.ToSlash(filepath.Join(filepath.Dir(p), ".ktrlr-installed"))
			tree[renamed] = e
			delete(tree, p)
		}
	}
	gen, ok := tree[agentsGenFileName]
	if !ok {
		return
	}
	lines := strings.Split(string(gen.data), "\n")
	if len(lines) < 5 || lines[0] != hiveLine1 || !strings.HasPrefix(lines[4], "This is the ") || !strings.HasSuffix(lines[4], hiveLine5Tail) {
		t.Fatalf("AGENTS.gen.md framing is not what the harness maps:\n%s", gen.data)
	}
	lines[0] = ktrlrLine1
	lines[4] = strings.TrimSuffix(lines[4], hiveLine5Tail) + ktrlrLine5Tail
	gen.data = []byte(strings.Join(lines, "\n"))
	tree[agentsGenFileName] = gen
}

// regenerate is AgentWorkspacesService.regenerate
// (cmd/desktop/internal/app/agent_workspaces_service.go:498-573) for a rooted
// workspace, over the exported loaders.
func regenerate(t *testing.T, root string) {
	t.Helper()
	ctx := context.Background()
	dir := filepath.Join(root, goldenWorkspaceDir)

	ws, err := LoadWorkspace(filepath.Join(dir, manifestFileName))
	if err != nil {
		t.Fatalf("load workspace: %v", err)
	}
	library, err := LoadLibrary(filepath.Join(root, libraryFileName))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("load mcps.yaml: %v", err)
	}
	skillLibrary, err := LoadSkillLibrary(SkillLibraryPath(root))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("load skills.yml: %v", err)
	}

	rendered := resolveSkills(t, root, ws, skillLibrary)
	servers := resolveServers(ctx, library, ws)

	if _, err := Generate(GenerateInput{Dir: dir, Workspace: ws, Servers: servers, Skills: rendered}); err != nil {
		t.Fatalf("Generate: %v", err)
	}
}

// resolveServers is AgentWorkspacesService.resolveServers
// (agent_workspaces_service.go:1921-1944), with the catalogue built from the
// exported Catalogue. The service's runtime-URL rewrite in catalogue()
// (:209-235) only touches shipped hive-* entries, which no fixture names.
func resolveServers(ctx context.Context, lib Library, ws Workspace) map[string]mcpcatalog.Server {
	lookPath := func(context.Context, string) (string, error) { return "", nil }
	byID := make(map[string]mcpcatalog.Server, len(ws.MCPs))
	for _, entry := range Catalogue(ctx, lib, lookPath) {
		if entry.Server.Transport != mcpcatalog.TransportStdio && entry.Server.URL == "" {
			continue
		}
		byID[entry.ID] = entry.Server
	}
	servers := make(map[string]mcpcatalog.Server, len(ws.MCPs))
	for _, id := range ws.MCPs {
		if srv, ok := byID[id]; ok {
			servers[id] = srv
		}
	}
	return servers
}

// resolveSkills is AgentWorkspacesService.resolveSkills
// (agent_workspaces_service.go:1946-1993) with no shipped skills: ktrlr ships
// none, and the service's shipped path (RenderSkill) is not exported.
func resolveSkills(t *testing.T, root string, ws Workspace, library SkillLibrary) []RenderedSkill {
	t.Helper()
	if len(ws.Skills) == 0 {
		return nil
	}
	shared, err := LoadSharedSkills(SharedSkillsDir(root))
	if err != nil {
		t.Fatalf("shared skills: %v", err)
	}
	bodies := make(map[string]string, len(shared))
	for _, skill := range shared {
		bodies[skill.Slug] = skill.Body
	}
	names := SkillNames(nil, shared)
	selected, _ := SelectSkills(library, ws.Skills, names)
	rendered := make([]RenderedSkill, 0, len(selected))
	for _, name := range selected {
		if body, ok := bodies[name.Slug]; ok {
			rendered = append(rendered, RenderedSkill{Slug: name.Slug, Body: body})
		}
	}
	return rendered
}

func TestKtrlrGolden(t *testing.T) {
	out := os.Getenv("KTRLR_GOLDEN_OUT")
	if out == "" {
		t.Skip("KTRLR_GOLDEN_OUT is not set")
	}
	fixtures := os.Getenv("KTRLR_GOLDEN_FIXTURES")
	if fixtures == "" {
		t.Fatal("KTRLR_GOLDEN_FIXTURES is not set")
	}
	files, err := filepath.Glob(filepath.Join(fixtures, "*.tree"))
	if err != nil || len(files) == 0 {
		t.Fatalf("no fixtures in %s (%v)", fixtures, err)
	}
	if err := os.MkdirAll(out, 0o755); err != nil {
		t.Fatal(err)
	}

	for _, file := range files {
		name := strings.TrimSuffix(filepath.Base(file), ".tree")
		t.Run(name, func(t *testing.T) {
			raw, err := os.ReadFile(file)
			if err != nil {
				t.Fatal(err)
			}
			base, overlay := splitStep2(decodeTree(t, raw))
			inboundMapping(t, base)
			inboundMapping(t, overlay)

			root := t.TempDir()
			unpackTree(t, base, root)
			regenerate(t, root)
			if len(overlay) > 0 {
				unpackTree(t, overlay, root)
				regenerate(t, root)
			}

			got := packTree(t, filepath.Join(root, goldenWorkspaceDir))
			outboundMapping(t, got)
			if err := os.WriteFile(filepath.Join(out, name+".tree"), encodeTree(got), 0o644); err != nil {
				t.Fatal(err)
			}
		})
	}
}

//! HERDR (B44): the HTML parser with a bound on the tree it makes.
//!
//! What the parser makes of a source can be many times its size: it opens
//! every unclosed `<b>` and the like again in each block after it. Which tags
//! are open only the parser knows, so the tree itself is counted and measured
//! while it grows.

use std::borrow::Cow;
use std::rc::Rc;

use html5ever::tendril::{StrTendril, TendrilSink as _};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, parse_document};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

use super::markdown_limits::{MAX_HTML_DEPTH, MAX_HTML_NODES, html_words_within_limit};

/// The document of `source`, or `None` when it is past what a view draws.
pub(super) fn document(source: &str) -> Option<RcDom> {
    if !html_words_within_limit(source) {
        return None;
    }
    let mut parser = parse_document(Bounded::default(), ParseOpts::default());
    // A tag at a time: the parser can only be stopped between two pieces.
    let mut rest = source;
    while !rest.is_empty() {
        let first = rest.chars().next().map_or(0, char::len_utf8);
        let end = rest[first..].find('<').map_or(rest.len(), |at| first + at);
        parser.process(StrTendril::from(&rest[..end]));
        if parser.tokenizer.sink.sink.is_past_limits() {
            return None;
        }
        rest = &rest[end..];
    }
    let tree = parser.finish();
    (!tree.is_past_limits() && !too_deep(&tree.dom.document)).then_some(tree.dom)
}

/// Whether elements nest deeper than `MAX_HTML_DEPTH`. What reads the tree
/// after this recurses.
fn too_deep(document: &Rc<Node>) -> bool {
    let mut open = vec![(document.clone(), 0)];
    while let Some((node, depth)) = open.pop() {
        if depth > MAX_HTML_DEPTH {
            return true;
        }
        open.extend(node.children.borrow().iter().map(|child| (child.clone(), depth + 1)));
    }
    false
}

#[derive(Default)]
struct Bounded {
    dom: RcDom,
    nodes: usize,
    too_deep: bool,
}

impl Bounded {
    fn is_past_limits(&self) -> bool {
        self.too_deep || self.nodes > MAX_HTML_NODES
    }

    fn count(&mut self, child: &NodeOrText<Handle>) {
        if matches!(child, NodeOrText::AppendText(_)) {
            self.nodes += 1;
        }
    }

    fn measure(&mut self, node: &Handle) {
        let mut at = node.clone();
        for _ in 0..=MAX_HTML_DEPTH {
            let parent = at.parent.take();
            at.parent.set(parent.clone());
            match parent.and_then(|parent| parent.upgrade()) {
                Some(parent) => at = parent,
                None => return,
            }
        }
        self.too_deep = true;
    }
}

impl TreeSink for Bounded {
    type Handle = Handle;
    type Output = Self;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&mut self, _: Cow<'static, str>) {}

    fn get_document(&mut self) -> Handle {
        self.dom.get_document()
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.dom.elem_name(target)
    }

    fn create_element(&mut self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.nodes += 1;
        self.dom.create_element(name, attrs, flags)
    }

    fn create_comment(&mut self, text: StrTendril) -> Handle {
        self.nodes += 1;
        self.dom.create_comment(text)
    }

    fn create_pi(&mut self, target: StrTendril, data: StrTendril) -> Handle {
        self.nodes += 1;
        self.dom.create_pi(target, data)
    }

    fn append(&mut self, parent: &Handle, child: NodeOrText<Handle>) {
        // Text joins the text before it: each line of a `<pre>` comes alone.
        let joins = parent
            .children
            .borrow()
            .last()
            .is_some_and(|last| matches!(last.data, NodeData::Text { .. }));
        if !joins {
            self.count(&child);
        }
        self.dom.append(parent, child);
        self.measure(parent);
    }

    fn append_before_sibling(&mut self, sibling: &Handle, child: NodeOrText<Handle>) {
        self.count(&child);
        self.dom.append_before_sibling(sibling, child);
        self.measure(sibling);
    }

    fn append_based_on_parent_node(&mut self, element: &Handle, prev_element: &Handle, child: NodeOrText<Handle>) {
        self.count(&child);
        self.dom.append_based_on_parent_node(element, prev_element, child);
        self.measure(prev_element);
    }

    fn append_doctype_to_document(&mut self, name: StrTendril, public_id: StrTendril, system_id: StrTendril) {
        self.dom.append_doctype_to_document(name, public_id, system_id);
    }

    fn get_template_contents(&mut self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }

    fn set_quirks_mode(&mut self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode);
    }

    fn add_attrs_if_missing(&mut self, target: &Handle, attrs: Vec<Attribute>) {
        self.dom.add_attrs_if_missing(target, attrs);
    }

    fn remove_from_parent(&mut self, target: &Handle) {
        self.dom.remove_from_parent(target);
    }

    fn reparent_children(&mut self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent);
        self.measure(new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, target: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(target)
    }
}

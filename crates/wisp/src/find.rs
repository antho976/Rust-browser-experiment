//! Find in page.
//!
//! The search reads the text the engine has already laid out, one block of text at a time, and
//! the match on show is the engine's own text selection. Nothing is added to the page for it:
//! no layout runs, and the page's scripts cannot tell that anyone is searching.

use blitz_dom::{BaseDocument, NodeId};

/// A run of text matching the search: a block of laid-out text and a byte range in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub block: NodeId,
    pub start: usize,
    pub end: usize,
}

/// Every match of `query` in the document, in the order the page reads. Letter case and the
/// kind of white space do not matter. A match does not run from one block of text into the
/// next. Text that is not laid out (`display: none`) is not searched.
pub fn search(document: &BaseDocument, query: &str) -> Vec<Match> {
    let needle: Vec<char> = query.chars().map(fold).collect();
    let mut matches = Vec::new();
    if needle.is_empty() {
        return matches;
    }
    let mut chars = Vec::new();
    let mut stack = vec![document.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = document.get_node(id) else { continue };
        if let Some(text) = node
            .element_data()
            .and_then(|element| element.inline_layout_data.as_deref())
            .map(|layout| layout.text.as_str())
        {
            chars.clear();
            chars.extend(text.char_indices().map(|(at, c)| (at, fold(c))));
            let mut i = 0;
            while i + needle.len() <= chars.len() {
                if needle.iter().zip(&chars[i..]).all(|(want, (_, have))| want == have) {
                    let end = chars.get(i + needle.len()).map_or(text.len(), |(at, _)| *at);
                    matches.push(Match { block: id, start: chars[i].0, end });
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
        // Laid-out children where there are some: text often sits in a block the engine made
        // up, which the page's own tree does not have.
        let laid_out = node.layout_children.borrow();
        let children = laid_out.as_deref().unwrap_or(&node.children);
        stack.extend(children.iter().rev().copied());
    }
    matches
}

/// One character as the search compares it.
fn fold(c: char) -> char {
    if c.is_whitespace() {
        return ' ';
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(only), None) => only,
        _ => c,
    }
}

/// How far down the page a match is, in CSS pixels from the top of the document, and the
/// height of its line.
pub fn place(document: &BaseDocument, found: &Match) -> Option<(f64, f64)> {
    let node = document.get_node(found.block)?;
    let text = node.element_data()?.inline_layout_data.as_deref()?;
    let scale = text.layout.scale();
    let line = text
        .layout
        .lines()
        .find(|line| line.text_range().end > found.start)
        .or_else(|| text.layout.lines().last())?;
    let metrics = line.metrics();
    let top = node.absolute_position(0.0, 0.0).y + text.block_offset + metrics.block_min_coord / scale;
    Some((top as f64, ((metrics.block_max_coord - metrics.block_min_coord) / scale) as f64))
}

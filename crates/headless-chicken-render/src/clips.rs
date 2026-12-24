//! Works around `z-index` children escaping `overflow: hidden`.
//!
//! The layout engine paints a box with a `z-index` from its stacking
//! context, skipping the clips in between: the usual scrolling logo strip
//! then runs across the whole page. Making those clips stacking contexts of
//! their own keeps their content inside.

use std::collections::HashSet;

use blitz_dom::{BaseDocument, NodeId};
use style::computed_values::position::T as Position;
use style::values::computed::Overflow;

/// Finds clipping boxes that a laid-out page's content escapes, isolates
/// them and lays the page out again. Does nothing on most pages.
pub(crate) fn contain_escapes(doc: &mut BaseDocument) {
    let mut leaking = HashSet::new();
    for (id, node) in doc.tree().iter() {
        let children = node.stacking_context.iter().flat_map(|sc| &sc.children);
        for child in children {
            mark_leaks(doc, child.node_id, id, &mut leaking);
        }
    }
    if leaking.is_empty() {
        return;
    }
    let mut mutator = doc.mutate();
    for id in leaking {
        mutator.set_style_property(id, "isolation", "isolate");
    }
    drop(mutator);
    doc.resolve_at_time_origin();
}

/// Collects the clips between `child` and its stacking context `root`.
fn mark_leaks(doc: &BaseDocument, child: NodeId, root: NodeId, leaking: &mut HashSet<NodeId>) {
    let position = |id: NodeId| {
        doc.get_node(id)
            .and_then(|n| n.primary_styles().map(|s| s.get_box().position))
            .unwrap_or(Position::Static)
    };
    // `absolute` boxes are only clipped from their containing block up.
    let mut absolute = match position(child) {
        Position::Fixed => return,
        position => position == Position::Absolute,
    };
    let mut next = doc.get_node(child).and_then(|n| n.layout_parent.get());
    while let Some(id) = next.filter(|id| *id != root) {
        let Some(node) = doc.get_node(id) else {
            return;
        };
        let own = position(id);
        if own == Position::Fixed {
            return;
        }
        if !absolute || own != Position::Static {
            let clips = node.primary_styles().is_some_and(|s| {
                let style = s.get_box();
                style.overflow_x != Overflow::Visible || style.overflow_y != Overflow::Visible
            });
            if clips && node.element_data().is_some() && !leaking.insert(id) {
                return; // Already walked from here.
            }
            absolute = own == Position::Absolute;
        }
        next = node.layout_parent.get();
    }
}

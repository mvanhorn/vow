//! Render the public surface of the standard library embedded in this compiler.
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;

use vow_hir::items::{name_token, visibility, Vis};
use vow_syntax::{parse, Mode, SyntaxKind::*, SyntaxNode};
use vow_types::lower::{is_type_node, segments};

use super::usage;

pub(super) fn run(args: &[String]) -> ExitCode {
    let (module, filter, member) = match args {
        [module] => (module, None, None),
        [module, ty] => (module, Some(ty.as_str()), None),
        [module, ty, member] => (module, Some(ty.as_str()), Some(member.as_str())),
        _ => return usage("expected vow api MODULE [TYPE [MEMBER]]"),
    };
    let files = vow_hir::std_files();
    let Some((_, source)) = files.iter().find(|(name, _)| name == module) else {
        let names = files.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        return usage(&format!(
            "unknown standard module `{module}`; modules: {}",
            names.join(", ")
        ));
    };
    let parsed = parse(source, Mode::Std);
    if !parsed.errors.is_empty() {
        return usage(&format!(
            "could not read embedded declarations for `{module}`"
        ));
    }
    let root = SyntaxNode::new_root(parsed.green);
    let mut groups: BTreeMap<String, Vec<SyntaxNode>> = BTreeMap::new();
    let mut private = BTreeSet::new();
    for node in root.children() {
        let Some(name) = name_token(&node) else {
            continue;
        };
        match node.kind() {
            STRUCT | ENUM | TYPE_ALIAS | INTERFACE => {
                if visibility(&node) == Vis::Pub {
                    groups.entry(name.text().into()).or_default().push(node);
                } else {
                    private.insert(name.text().to_owned());
                }
            }
            FN | CONST if visibility(&node) == Vis::Pub => {
                groups.entry(String::new()).or_default().push(node);
            }
            _ => {}
        }
    }
    for node in root.children_of(IMPL) {
        let names: Vec<_> = node
            .children()
            .filter(|n| is_type_node(n.kind()))
            .filter_map(|n| segments(&n).pop().map(|(name, _)| name))
            .collect();
        let Some(target) = names.last() else { continue };
        if names.iter().any(|n| private.contains(n)) {
            continue;
        }
        groups.entry(target.clone()).or_default().push(node);
    }
    if let Some(ty) = filter {
        let Some(nodes) = groups.get(ty).filter(|_| !ty.is_empty()) else {
            return usage(&format!(
                "unknown public type `{ty}` in standard module `{module}`"
            ));
        };
        let mut found = false;
        for node in nodes {
            if let Some(output) = declaration(node, member) {
                println!("{output}");
                found = true;
            }
        }
        if let Some(member) = member.filter(|_| !found) {
            return usage(&format!(
                "unknown public member `{member}` on `{module}.{ty}`"
            ));
        }
    } else {
        for node in groups.values().flatten() {
            if let Some(output) = declaration(node, None) {
                println!("{output}");
            }
        }
    }
    ExitCode::SUCCESS
}

/// Preserve signature tokens and punctuation, folding only intervening trivia.
fn header(node: &SyntaxNode) -> String {
    let end = node
        .children()
        .find(|c| matches!(c.kind(), BLOCK | FIELD_LIST | VARIANT_LIST | ITEM_LIST))
        .map_or(node.span().end, |c| c.span().start);
    let mut line = String::new();
    let mut space = false;
    for token in node.tokens().take_while(|t| t.span().start < end) {
        if token.kind().is_trivia() {
            space = true;
        } else {
            if space && !line.is_empty() {
                line.push(' ');
            }
            line.push_str(token.text());
            space = false;
        }
    }
    line
}

fn declaration(node: &SyntaxNode, filter: Option<&str>) -> Option<String> {
    let interface_impl = node.kind() == IMPL && node.token(FOR_KW).is_some();
    let mut lines = vec![header(node)];
    for list in node
        .children()
        .filter(|c| matches!(c.kind(), FIELD_LIST | VARIANT_LIST | ITEM_LIST))
    {
        for member in list.children() {
            let visible = match member.kind() {
                VARIANT | ASSOC_TYPE => true,
                FN if node.kind() == INTERFACE || interface_impl => true,
                FIELD | FN | CONST => visibility(&member) == Vis::Pub,
                _ => false,
            };
            if visible
                && filter.is_none_or(|name| name_token(&member).is_some_and(|t| t.text() == name))
            {
                lines.push(format!("    {}", header(&member)));
            }
        }
    }
    let show_header = filter.is_none() && (node.kind() != IMPL || interface_impl);
    (show_header || lines.len() > 1).then(|| lines.join("\n"))
}

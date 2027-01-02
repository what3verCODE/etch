#![feature(default_field_values, rustc_private)]

extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;

use dylint_linting::{declare_lint, declare_lint_pass};
use rustc_errors::DiagDecorator;
use rustc_hir::{
    Expr, ExprKind, Node,
    def_id::{DefId, LOCAL_CRATE, LocalDefId},
};
use rustc_lint::{LateContext, LateLintPass, LintContext, LintStore};
use rustc_middle::ty::{self, TyCtxt};

dylint_linting::dylint_library!();

declare_lint! {
    pub ETCH_RENDER_EFFECT,
    Deny,
    "GPUI state changes during rendering"
}
declare_lint! {
    pub ETCH_BLOCKING_IO,
    Deny,
    "blocking operations on the editor foreground thread"
}
declare_lint! {
    pub ETCH_PROCESS_OWNERSHIP,
    Deny,
    "starting a child process inside the editor"
}
declare_lint_pass!(Etch => [ETCH_RENDER_EFFECT, ETCH_BLOCKING_IO, ETCH_PROCESS_OWNERSHIP]);

#[unsafe(no_mangle)]
pub extern "Rust" fn register_lints(_: &rustc_session::Session, store: &mut LintStore) {
    store.register_lints(&[ETCH_RENDER_EFFECT, ETCH_BLOCKING_IO, ETCH_PROCESS_OWNERSHIP]);
    store.register_late_lint_pass(Box::new(|_| Box::new(Etch)));
}

impl<'tcx> LateLintPass<'tcx> for Etch {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let Some(id) = callee(cx, expr) else { return };
        let tcx = cx.tcx;
        if forbidden_launch(tcx, id) {
            cx.emit_span_lint(
                ETCH_PROCESS_OWNERSHIP,
                expr.span,
                DiagDecorator(|diag| {
                    diag.primary_message("the editor may not launch child processes");
                    diag.help("delegate process management to the backend");
                }),
            );
        }
        if render_effect(tcx, id) && renders(tcx, caller(cx, expr)) {
            cx.emit_span_lint(
                ETCH_RENDER_EFFECT,
                expr.span,
                DiagDecorator(|diag| {
                    diag.primary_message(
                        "changing GPUI state during render can schedule another frame",
                    );
                    diag.help("update the entity or notify from the event that changes the state");
                }),
            );
        } else if blocking(tcx, id) && foreground(cx, caller(cx, expr)) {
            cx.emit_span_lint(
                ETCH_BLOCKING_IO,
                expr.span,
                DiagDecorator(|diag| {
                    diag.primary_message(format!(
                        "this call to `{}` can block the editor thread",
                        tcx.item_name(id)
                    ));
                    diag.help(
                        "run the blocking operation on a worker and deliver the result to the UI",
                    );
                }),
            );
        }
    }
}

fn callee(cx: &LateContext<'_>, expr: &Expr<'_>) -> Option<DefId> {
    match expr.kind {
        ExprKind::MethodCall(..) => cx.typeck_results().type_dependent_def_id(expr.hir_id),
        ExprKind::Call(f, _) => match cx.typeck_results().expr_ty(f).kind() {
            ty::FnDef(id, _) => Some(*id),
            _ => None,
        },
        _ => None,
    }
}

fn is_gpui(tcx: TyCtxt<'_>, id: DefId) -> bool {
    tcx.crate_name(id.krate).as_str() == "gpui"
}

fn method_owner(tcx: TyCtxt<'_>, id: DefId) -> Option<DefId> {
    if let Some(trait_id) = tcx.trait_of_assoc(id) {
        return Some(trait_id);
    }
    let impl_id = tcx.inherent_impl_of_assoc(id)?;
    let ty = tcx.type_of(impl_id).instantiate_identity().skip_norm_wip();
    Some(ty.ty_adt_def()?.did())
}

fn forbidden_launch(tcx: TyCtxt<'_>, id: DefId) -> bool {
    if !matches!(tcx.item_name(id).as_str(), "spawn" | "status" | "output") {
        return false;
    }
    let Some(command) = method_owner(tcx, id) else {
        return false;
    };
    if !matches!(
        tcx.def_path_str(command).as_str(),
        "std::process::Command" | "async_process::Command" | "tokio::process::Command"
    ) {
        return false;
    }
    let target = tcx.crate_name(LOCAL_CRATE);
    if target.as_str() == "editor_lints" {
        return true;
    }
    if tcx.sess.opts.test
        || !matches!(
            target.as_str(),
            "etch"
                | "etch_desktop"
                | "etch_editor"
                | "etch_web"
                | "etch_ui"
                | "etch_client"
                | "etch_core"
                | "etch_exchange"
                | "transport"
                | "ui"
        )
    {
        return false;
    }
    true
}

// Only inherit the caller for callbacks the API runs before it returns.
// In particular, a listener or a lazy Iterator::map can outlive render.
fn synchronous(tcx: TyCtxt<'_>, method: DefId) -> bool {
    let Some(owner) = method_owner(tcx, method) else {
        return false;
    };
    let name = tcx.item_name(owner);
    match tcx.crate_name(owner.krate).as_str() {
        "gpui" => name.as_str() == "FluentBuilder",
        "core" => matches!(
            (name.as_str(), tcx.item_name(method).as_str()),
            (
                "Option" | "Result",
                "map" | "and_then" | "is_some_and" | "is_ok_and" | "unwrap_or_else"
            ) | (
                "Iterator",
                "any" | "all" | "find" | "find_map" | "position" | "for_each"
            )
        ),
        _ => false,
    }
}

fn caller(cx: &LateContext<'_>, expr: &Expr<'_>) -> LocalDefId {
    let tcx = cx.tcx;
    let mut owner = tcx.hir_enclosing_body_owner(expr.hir_id);
    while let Node::Expr(closure) = tcx.hir_node_by_def_id(owner) {
        let Node::Expr(parent) = tcx.parent_hir_node(closure.hir_id) else {
            break;
        };
        let immediate = matches!(parent.kind, ExprKind::Call(f, _) if f.hir_id == closure.hir_id);
        if !immediate && !callee(cx, parent).is_some_and(|id| synchronous(tcx, id)) {
            break;
        }
        owner = tcx.hir_enclosing_body_owner(parent.hir_id);
    }
    owner
}

fn renders(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    tcx.trait_impl_of_assoc(owner.to_def_id())
        .is_some_and(|impl_id| {
            let id = tcx.impl_trait_id(impl_id);
            is_gpui(tcx, id) && matches!(tcx.item_name(id).as_str(), "Render" | "RenderOnce")
        })
}

fn foreground(cx: &LateContext<'_>, owner: LocalDefId) -> bool {
    cx.tcx.hir_body_owned_by(owner).params.iter().any(|param| {
        cx.typeck_results()
            .node_type_opt(param.pat.hir_id)
            .and_then(|ty| ty.peel_refs().ty_adt_def())
            .is_some_and(|def| {
                let id = def.did();
                let name = cx.tcx.item_name(id);
                matches!(
                    (cx.tcx.crate_name(id.krate).as_str(), name.as_str()),
                    ("gpui", "App" | "Window" | "Context")
                        | ("egui", "Ui" | "Context")
                        | ("eframe", "Frame")
                )
            })
    })
}

fn render_effect(tcx: TyCtxt<'_>, id: DefId) -> bool {
    if tcx.crate_name(id.krate).as_str() == "ui" {
        return matches!(
            tcx.def_path_str(id).as_str(),
            "ui::update_if_alive" | "ui::update_in_if_alive"
        );
    }
    if !is_gpui(tcx, id) {
        return false;
    }
    let Some(owner) = method_owner(tcx, id) else {
        return false;
    };
    matches!(
        (tcx.item_name(owner).as_str(), tcx.item_name(id).as_str()),
        ("Context" | "App", "notify")
            | (
                "Entity" | "WeakEntity",
                "update" | "update_in" | "write" | "as_mut"
            )
            | ("AppContext", "update_entity" | "as_mut" | "update_window")
            | ("VisualContext", "update_window_entity")
            | ("WindowHandle" | "AnyWindowHandle", "update")
    )
}

fn blocking(tcx: TyCtxt<'_>, id: DefId) -> bool {
    let name = tcx.item_name(id);
    match tcx.crate_name(id.krate).as_str() {
        "transport" => return tcx.def_path_str(id) == "transport::request",
        "etch_client" => {
            return method_owner(tcx, id).is_some_and(|ty| {
                tcx.def_path_str(ty) == "etch_client::Client"
                    && matches!(
                        name.as_str(),
                        "open"
                            | "fork"
                            | "request"
                            | "write"
                            | "list"
                            | "identity"
                            | "projects"
                            | "read"
                            | "read_with_location"
                            | "sync"
                            | "sync_with_location"
                    )
            });
        }
        "async_channel" => return matches!(name.as_str(), "recv_blocking" | "send_blocking"),
        "std" => {}
        _ => return false,
    }
    let Some(owner) = method_owner(tcx, id) else {
        return matches!(
            name.as_str(),
            "sleep" | "sleep_until" | "park" | "park_timeout"
        ) || tcx.def_path_str(id).starts_with("std::fs::");
    };
    matches!(
        (tcx.item_name(owner).as_str(), name.as_str()),
        ("Command", "spawn" | "status" | "output")
            | ("Child", "wait" | "wait_with_output")
            | (
                "File" | "OpenOptions",
                "open" | "create" | "create_new" | "sync_all" | "sync_data"
            )
            | (
                "Path",
                "exists"
                    | "try_exists"
                    | "is_file"
                    | "is_dir"
                    | "is_symlink"
                    | "metadata"
                    | "symlink_metadata"
                    | "canonicalize"
                    | "read_dir"
                    | "read_link"
            )
            | ("TcpStream", "connect" | "connect_timeout")
            | ("Receiver", "recv" | "recv_timeout")
            | ("SyncSender", "send")
            | ("JoinHandle" | "ScopedJoinHandle", "join")
            | (
                "Condvar",
                "wait" | "wait_while" | "wait_timeout" | "wait_timeout_while"
            )
    )
}

use hir::diagnostics::ConsoleSink;
use hir::{CompilationDB, DiagnosticSink, Module, Paramset};

/// A paramset's exported identity and the module supplying its behavior.
pub struct ParamsetInfo {
    pub paramset: Paramset,
    pub base_module: Module,
}

pub fn collect_paramsets(db: &CompilationDB, sink: &mut ConsoleSink) -> Option<Vec<ParamsetInfo>> {
    let cu = db.compilation_unit();
    cu.diagnostics(db, sink);
    if sink.summary(&cu.name(db)) {
        return None;
    }

    Some(
        cu.paramsets(db)
            .into_iter()
            .map(|paramset| ParamsetInfo {
                base_module: paramset.base_module(db).expect("paramset base validated by frontend"),
                paramset,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests;

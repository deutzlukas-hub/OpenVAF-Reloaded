use hir::diagnostics::ConsoleSink;
use hir::{CompilationDB, ParamsetBase, Type};

use crate::paramset_info::ParamsetInfo;

fn plans(db: &CompilationDB) -> Option<Vec<ParamsetInfo>> {
    let mut sink = ConsoleSink::new(db);
    let modules = crate::collect_modules(db, false, &mut sink)?;
    let cu = db.compilation_unit();
    cu.diagnostics(db, &mut sink);
    if sink.summary(&cu.name(db)) {
        return None;
    }
    // Exercise internal plans while public compilation remains guarded.
    let plans = cu
        .paramsets(db)
        .into_iter()
        .map(|ps| ParamsetInfo::collect(db, cu, &modules, ps, &mut sink))
        .collect();
    (!sink.summary(&cu.name(db))).then_some(plans)
}

#[test]
fn layered_bindings_keep_types_defaults_owners_and_device_isolation() {
    let db = CompilationDB::new_virtual(
        r#"
        module core;
            parameter real gain = 1 from (0:100];
            parameter real bias = gain + 1;
        endmodule
        paramset middle core;
            parameter integer steps = 2 from [1:8];
            aliasparam count = steps;
            parameter real scale = steps * 2;
            .gain = scale;
        endparamset
        paramset top middle;
            (* type="instance" *) parameter real steps = 2.6;
            .count = steps;
        endparamset
        paramset sibling middle;
            parameter real steps = 4.6;
            .steps = steps;
        endparamset
    "#,
    )
    .unwrap();
    let plans = plans(&db).unwrap();
    let layers = db.compilation_unit().paramsets(&db);
    let top = &plans[1];
    let sibling = &plans[2];
    assert_eq!(top.paramsets, [layers[1], layers[0]]);
    assert_eq!(top.base_module, plans[0].base_module);
    assert_eq!(top.params.len(), 1);
    let public = *top.params.keys().next().unwrap();
    let hidden = &top.hidden_params;
    assert_eq!(
        hidden.iter().map(|p| p.param.name(&db)).collect::<Vec<_>>(),
        ["steps", "scale", "gain", "bias"]
    );
    assert_ne!(hidden[0].param, public);
    assert_eq!(hidden[0].param.ty(&db), Type::Integer);
    assert_eq!(hidden[0].param.bounds(&db).len(), 1);
    assert_eq!(hidden[0].owner, ParamsetBase::Paramset(layers[0]));
    assert_eq!(hidden[1].owner, ParamsetBase::Paramset(layers[0]));
    assert_eq!(hidden[2].owner, ParamsetBase::Module(top.base_module));
    assert_eq!(hidden[3].owner, ParamsetBase::Module(top.base_module));
    assert_eq!(hidden[0].assignment, Some(layers[1].assignments(&db)[0]));
    assert!(hidden[1].assignment.is_none());
    assert_eq!(hidden[2].assignment, Some(layers[0].assignments(&db)[0]));
    assert!(hidden[3].assignment.is_none());
    assert!(hidden.iter().all(|p| p.is_instance));
    assert!(sibling.hidden_params.iter().all(|p| !p.is_instance));
    assert_eq!(hidden[0].param, sibling.hidden_params[0].param);
    assert_ne!(hidden[0].assignment, sibling.hidden_params[0].assignment);
    // Independently collected middle keeps its own interface public.
    assert!(plans[0].params.contains_key(&hidden[0].param));
    assert_eq!(plans[0].hidden_params.len(), 2);
    assert_eq!(top.assignments.len(), 2);
}

#[test]
fn many_empty_layers_and_same_named_declarations_remain_distinct() {
    let mut source = String::from(
        "module core; parameter real x = 1; endmodule\n\
         paramset p0 core; parameter real x = 2; .x = x; endparamset\n",
    );
    for i in 1..64 {
        source.push_str(&format!(
            "paramset p{i} p{}; parameter real x = 3; .x = x; endparamset\n",
            i - 1
        ));
    }
    source.push_str("paramset empty p63; endparamset");
    let db = CompilationDB::new_virtual(&source).unwrap();
    let plans = plans(&db).unwrap();
    let plan = plans.last().unwrap();
    assert_eq!(plan.paramsets.len(), 65);
    assert!(plan.params.is_empty());
    assert_eq!(plan.hidden_params.len(), 65);
    let identities: std::collections::HashSet<_> =
        plan.hidden_params.iter().map(|p| p.param).collect();
    assert_eq!(identities.len(), 65);
    assert!(plan.hidden_params[0].assignment.is_none());
    assert!(plan.hidden_params[1..].iter().all(|p| p.assignment.is_some()));
}

#[test]
fn duplicate_alias_assignments_to_intermediate_parameters_are_rejected() {
    let db = CompilationDB::new_virtual(
        r#"
        module core; endmodule
        paramset middle core;
            parameter real x = 1;
            aliasparam alias_x = x;
        endparamset
        paramset top middle;
            .x = 2;
            .alias_x = 3;
        endparamset
    "#,
    )
    .unwrap();
    assert!(plans(&db).is_none());
}

#[test]
fn intermediate_localparams_and_empty_layers_keep_their_defaults() {
    let db = CompilationDB::new_virtual(
        r#"
        module core; parameter real x = 1; endmodule
        paramset middle core;
            parameter real seed = 2;
            localparam real doubled = seed * 2 from [0:10];
            .x = doubled;
        endparamset
        paramset empty middle; endparamset
        paramset top empty; endparamset
    "#,
    )
    .unwrap();
    let plans = plans(&db).unwrap();
    let top = plans.last().unwrap();
    assert_eq!(top.paramsets.len(), 3);
    assert!(top.params.is_empty());
    assert_eq!(top.hidden_params.len(), 3);
    let local = &top.hidden_params[1];
    assert!(local.param.is_local(&db));
    assert_eq!(local.param.bounds(&db).len(), 1);
    assert!(local.assignment.is_none());
    assert!(top.hidden_params[0].assignment.is_none());
    assert!(top.hidden_params[2].assignment.is_some());
}

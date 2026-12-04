use hir::CompilationDB;

fn diagnostics(source: &str) -> String {
    let db = CompilationDB::new_virtual(source).unwrap();
    db.compilation_unit().test_diagnostics(&db)
}

#[test]
fn forward_chain_targets_only_the_next_interface() {
    let source = r#"
        paramset top middle;
            parameter real drive = 2.6;
            .count = drive;
        endparamset
        paramset middle core;
            parameter integer steps = 2;
            aliasparam count = steps;
            .gain = steps;
        endparamset
        module core;
            parameter real gain = 1;
        endmodule
    "#;
    assert!(diagnostics(source).is_empty(), "{}", diagnostics(source));
    let db = CompilationDB::new_virtual(source).unwrap();
    let cu = db.compilation_unit();
    let layers = cu.paramsets(&db);
    assert_eq!(layers[0].base(&db), Some(hir::ParamsetBase::Paramset(layers[1])));
    assert_eq!(layers[1].base(&db), Some(hir::ParamsetBase::Module(cu.modules(&db)[0])));
    assert_eq!(layers[0].base_module(&db), None);
    let bypass = diagnostics(&source.replace(".count = drive", ".gain = drive"));
    assert!(bypass.contains("gain"), "{bypass}");
    assert!(!bypass.is_empty());
    let local = diagnostics(&source.replace("parameter integer steps", "localparam integer steps"));
    assert!(local.contains("localparam"), "{local}");
}

#[test]
fn cycles_report_the_chain() {
    for (source, names) in [
        ("paramset a a; endparamset", vec!["a -> a"]),
        (
            "paramset a b; endparamset paramset b c; endparamset paramset c a; endparamset",
            vec!["a -> b -> c -> a"],
        ),
    ] {
        let output = diagnostics(source);
        assert!(output.contains("cycle"), "{output}");
        for name in names {
            assert!(output.contains(name), "{output}");
        }
    }
}

#[test]
fn long_chains_and_shared_ancestors_resolve() {
    let mut source = String::from("module core; endmodule paramset p0 core; endparamset\n");
    for i in 1..256 {
        source.push_str(&format!("paramset p{i} p{}; endparamset\n", i - 1));
    }
    source.push_str("paramset sibling p255; endparamset");
    assert!(diagnostics(&source).is_empty());
}

#[test]
fn invalid_and_ambiguous_bases_are_rejected() {
    for source in [
        "paramset a missing; endparamset",
        "nature wrong; units=\"V\"; access=V; endnature paramset a wrong; endparamset",
        "module core; endmodule paramset p core; endparamset paramset p core; endparamset paramset top p; endparamset",
    ] {
        assert!(!diagnostics(source).is_empty(), "{source}");
    }
}

#[test]
fn assignment_types_and_rhs_scope_are_checked_at_each_boundary() {
    let source = r#"
        module core; parameter real gain = 1; endmodule
        paramset middle core;
            parameter real value = 2;
            .gain = value;
        endparamset
        paramset top middle;
            parameter real drive = 3;
            .value = drive;
        endparamset
    "#;
    for invalid in [
        source.replace(".value = drive", ".value = \"bad\""),
        source.replace(".value = drive", ".value = middle.value"),
        source.replace(".gain = value", ".gain = core.gain"),
    ] {
        assert!(!diagnostics(&invalid).is_empty(), "{invalid}");
    }
}

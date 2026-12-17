use std::f64::consts;
use std::ffi::OsStr;
use std::path::Path;

use camino::{Utf8Path, Utf8PathBuf};
use expect_test::expect_file;
use float_cmp::assert_approx_eq;
use mini_harness::{harness, Result};
use openvaf::{CompilationDestination, CompilationTermination, LLVMCodeGenOptLevel};
use stdx::{ignore_dev_tests, openvaf_test_data, project_root};
use target::spec::Target;

use crate::load::{
    load_osdi_lib, EvalFlags, OsdiDescriptor, OsdiInstance, OsdiModel, MODULEFLAG_COMPACT,
    MODULEFLAG_FINAL_STEP, MODULEFLAG_INITIAL_STEP,
};
use crate::mock_sim::{MockSimulation, ALPHA};

mod laplace;
mod load;
mod mock_sim;

fn absdelay_maxdelay_offset_test() -> Result<()> {
    const SRC: &str = r#"`include "constants.vams"
`include "disciplines.vams"

module absdelay_mix(A,B,C);
    inout A, B, C;
    electrical A,B,C;

    branch (A,B) br_a_b;
    branch (B,C) br_b_c;

    parameter real td = 1e-9 from [0:inf];
    parameter real tdmax = 2e-9 from [0:inf];

    analog begin
        I(br_a_b) <+ absdelay(V(br_a_b), td);
        I(br_b_c) <+ absdelay(V(br_b_c), td, tdmax);
    end
endmodule
"#;
    let root_file: Utf8PathBuf =
        Utf8PathBuf::try_from(std::env::temp_dir())?.join("openvaf_absdelay_maxdelay_test.va");
    std::fs::write(&root_file, SRC)?;
    let descr = compile_and_load(&root_file);
    println!("absdelay_count = {}", descr.absdelay_count);
    assert_eq!(descr.absdelay_count, 2);
    let slots =
        unsafe { std::slice::from_raw_parts(descr.absdelays, descr.absdelay_count as usize) };
    for (i, s) in slots.iter().enumerate() {
        println!(
            "slot {i}: y_node={} z_node={} td_offset={} maxdelay_offset={}",
            s.y_node, s.z_node, s.td_offset, s.maxdelay_offset
        );
    }
    let no_max = slots.iter().find(|s| s.maxdelay_offset == u32::MAX).unwrap();
    let has_max = slots.iter().find(|s| s.maxdelay_offset != u32::MAX).unwrap();
    assert_eq!(no_max.maxdelay_offset, u32::MAX, "2-arg slot must have maxdelay_offset == MAX");
    assert_ne!(has_max.maxdelay_offset, u32::MAX, "3-arg slot must have a real maxdelay_offset");
    assert_ne!(
        has_max.maxdelay_offset, has_max.td_offset,
        "maxdelay_offset must differ from td_offset"
    );
    Ok(())
}

fn compile_and_load(root_file: &Utf8Path) -> &'static OsdiDescriptor {
    let libs = compile_and_load_modules(root_file, true);
    assert_eq!(libs.len(), 1);
    &libs[0]
}

/// `compact` disables full Verilog-A (`-s`)
fn compile_and_load_modules(root_file: &Utf8Path, compact: bool) -> &'static [OsdiDescriptor] {
    let lib_file = compile_modules(root_file, compact);
    unsafe { load_osdi_lib(&lib_file).unwrap() }
}

fn compile_modules(root_file: &Utf8Path, compact: bool) -> Utf8PathBuf {
    let openvaf_opts = openvaf::Opts {
        defines: Vec::new(),
        codegen_opts: Vec::new(),
        lints: Vec::new(),
        input: root_file.to_path_buf(),
        output: CompilationDestination::Path { lib_file: root_file.with_extension("osdi") },
        include: Vec::new(),
        opt_lvl: LLVMCodeGenOptLevel::LLVMCodeGenLevelAggressive,
        target: Target::host_target().expect(
            "Failed to determine host target. This architecture may not be supported by OpenVAF. \
             Supported targets include: x86_64-unknown-linux, aarch64-unknown-linux, riscv64-unknown-linux, etc."
        ),
        target_cpu: "native".to_owned(),
        dry_run: false,
        dump_mir: false,
        dump_unopt_mir: false,
        dump_ir: false,
        dump_unopt_ir: false,
        compact,
        dump_hs: false,
    };

    let res = openvaf::compile(&openvaf_opts).unwrap();
    let lib_file = match res {
        CompilationTermination::Compiled { lib_file } => lib_file,
        CompilationTermination::FatalDiagnostic => {
            panic!("openvaf: compilation of {root_file} failed");
        }
    };
    lib_file
}

fn paramset_overloads_compile_independently() -> Result<()> {
    const BASE: &str = r#"`include "disciplines.vams"
module base(p, n);
    inout p, n;
    electrical p, n;
    parameter real conductance = 1;
    analog I(p, n) <+ V(p, n) * conductance;
endmodule
"#;
    const FIRST: &str = "
paramset device base;
    parameter real scale = 2;
    .conductance = scale;
endparamset
";
    const SECOND: &str = "
paramset device base;
    parameter real scale = 3;
    .conductance = 2 * scale;
endparamset
";

    let temp = Utf8PathBuf::try_from(std::env::temp_dir())?;
    for compact in [false, true] {
        for order in [[(FIRST, 4.0), (SECOND, 12.0)], [(SECOND, 12.0), (FIRST, 4.0)]] {
            let [(first, _), (second, _)] = order;
            let root_file = temp.join(format!("openvaf_paramset_{}.va", stdx::unique_suffix()));
            std::fs::write(&root_file, format!("{BASE}{first}{second}"))?;
            let descriptors = compile_and_load_modules(&root_file, compact);
            assert_eq!(descriptors.len(), order.len());
            for (descriptor, (_, expected)) in descriptors.iter().zip(order) {
                assert_eq!(unsafe { load::osdi_str(descriptor.name) }, "device");
                let model = descriptor.new_model();
                model.process_params()?;
                let mut instance = model.new_instance();
                let mut sim = instance.mock_simulation(&model, descriptor.num_terminals, 300.0)?;
                sim.set_voltage("p", 2.0);
                sim.set_voltage("n", 0.0);
                instance.eval(&model, &mut sim, EvalFlags::empty());
                instance.load_dae(&model, &mut sim);
                assert_eq!(sim.read_residual("p"), (expected, 0.0));
                assert_eq!(sim.read_residual("n"), (-expected, 0.0));
            }
        }
    }
    Ok(())
}

// fn integration_test(dir: &str) -> Result {
//     let path: Utf8PathBuf = project_root().join("integration_tests").try_into().unwrap();
//     let name = dir.to_lowercase();
//     let main_file = path.join(dir).join(format!("{name}.va"));
//     let device = compile_and_load(&main_file);

//     Ok(())
// }

fn integration_test(dir: &Path) -> Result {
    let name = dir.file_name().unwrap().to_str().unwrap().to_lowercase();
    let main_file = dir.join(format!("{name}.va"));
    test_descriptor(&main_file)?;
    Ok(())
}

/// Test a single Verilog-A file directly (for VACASK models)
/// Uses "vacask_" prefix for snapshot names to avoid conflicts with OpenVAF models
fn vacask_test(file: &Path) -> Result {
    test_descriptor_with_prefix(file, "vacask_")?;
    Ok(())
}

/// Test a single Verilog-A file with SPICE naming prefix
fn vacask_spice_test(file: &Path) -> Result {
    test_descriptor_with_prefix(file, "vacask_spice_")?;
    Ok(())
}

/// Test a single Verilog-A file with simplified SPICE naming prefix
fn vacask_spice_sn_test(file: &Path) -> Result {
    test_descriptor_with_prefix(file, "vacask_spice_sn_")?;
    Ok(())
}

/// Filter to only include .va files
fn is_va_file(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("va"))
}

/// Get path to VACASK devices directory
fn vacask_devices() -> std::path::PathBuf {
    project_root().join("external/vacask/devices")
}

fn test_descriptor(main_file: &Path) -> Result<&'static OsdiDescriptor> {
    test_descriptor_with_prefix(main_file, "")
}

fn test_descriptor_with_prefix(main_file: &Path, prefix: &str) -> Result<&'static OsdiDescriptor> {
    let main_file: &Utf8Path = main_file.try_into().unwrap();
    let name = main_file.file_stem().unwrap();
    let desc = compile_and_load(main_file);
    let expect = format!("{desc:?}");
    let test_dir = openvaf_test_data("osdi");
    expect_file![test_dir.join(format!("{prefix}{name}.snap"))].assert_eq(&expect);
    let default_model = desc.new_model();
    default_model.process_params()?;
    let mut instance = default_model.new_instance();
    instance.process_params(&default_model, desc.num_terminals, 300.0)?;
    Ok(desc)
}

macro_rules! assert_approx_eq {
    ($val: expr, $resist: expr, $react: expr) => {
        let (resist, react) = $val;
        let resist_ref: f64 = $resist;
        if (resist - resist_ref).abs() / resist.min(resist_ref) >= 0.01 {
            float_cmp::assert_approx_eq!(f64, resist, resist_ref, epsilon = 1e-10)
        }
        let react_ref: f64 = $react;
        if (react - react_ref).abs() / react.min(react_ref) >= 0.01 {
            float_cmp::assert_approx_eq!(f64, react, react_ref, epsilon = 1e-10)
        }
    };
}

fn test_limit() -> Result<()> {
    // skipping in CI for now as we don't have a toolchain there
    // currently
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const KB: f64 = 1.3806488e-23;
    const Q: f64 = 1.602176565e-19;
    const VT: f64 = KB * 300.0 / Q;
    const IS: f64 = 1e-12;
    const CJ0: f64 = 10e-9;
    let vcrit = VT * f64::ln(VT / (consts::SQRT_2 * IS));
    let check_dae_equations = |sim: &MockSimulation, vd_lim, vd| {
        let id = |vd| IS * (f64::exp(vd / VT) - 1.0);
        let id_vd = |vd| IS / VT * f64::exp(vd / VT);
        let cj = |vd| CJ0 * vd;
        assert_approx_eq!(sim.read_jacobian("A", "A"), id_vd(vd_lim), CJ0);
        assert_approx_eq!(sim.read_jacobian("C", "C"), id_vd(vd_lim), CJ0);
        assert_approx_eq!(sim.read_jacobian("A", "C"), -id_vd(vd_lim), -CJ0);
        assert_approx_eq!(sim.read_jacobian("C", "A"), -id_vd(vd_lim), -CJ0);
        assert_approx_eq!(
            sim.read_residual("A"),
            id(vd_lim) - id_vd(vd_lim) * (vd_lim - vd),
            cj(vd_lim) - CJ0 * (vd_lim - vd)
        );
        assert_approx_eq!(
            sim.read_residual("C"),
            id_vd(vd_lim) * (vd_lim - vd) - id(vd_lim),
            CJ0 * (vd_lim - vd) - cj(vd_lim)
        );
    };

    let check_spice_equations = |sim: &MockSimulation, vd_lim, vd| {
        let id = |vd| IS * (f64::exp(vd / VT) - 1.0);
        let id_vd = |vd| IS / VT * f64::exp(vd / VT);
        let cj = |vd| CJ0 * vd;
        assert_approx_eq!(
            sim.read_residual("A"),
            id_vd(vd_lim) * vd_lim - id(vd_lim) + ALPHA * (CJ0 * vd_lim - cj(vd_lim)),
            0.0
        );
        assert_approx_eq!(
            sim.read_residual("C"),
            id_vd(vd_lim) * (vd_lim - vd) - id(vd_lim),
            CJ0 * (vd_lim - vd) - cj(vd_lim)
        );
        assert_approx_eq!(sim.read_jacobian("A", "A"), id_vd(vd_lim) + ALPHA * CJ0, 0.0);
        assert_approx_eq!(sim.read_jacobian("C", "C"), id_vd(vd_lim) + ALPHA * CJ0, 0.0);
        assert_approx_eq!(sim.read_jacobian("A", "C"), -id_vd(vd_lim) - ALPHA * CJ0, 0.0);
        assert_approx_eq!(sim.read_jacobian("C", "A"), -id_vd(vd_lim) - ALPHA * CJ0, 0.0);
    };

    // compile model and setup simulation
    let desc = test_descriptor(&openvaf_test_data("osdi").join("diode_lim.va"))?;
    let model = desc.new_model();
    model.set_real_param(1, IS);
    model.set_real_param(5, CJ0);
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    instance.eval(&model, &mut sim, EvalFlags::INIT_LIM | EvalFlags::ENABLE_LIM);
    instance.load_dae(&model, &mut sim);
    check_dae_equations(&sim, vcrit, 0.0);
    sim.clear();
    instance.load_spice(&model, &mut sim);
    check_spice_equations(&sim, vcrit, 0.0);

    sim.next_iter();
    sim.set_voltage("A", 2.0 * vcrit);
    instance.eval(&model, &mut sim, EvalFlags::ENABLE_LIM);
    instance.load_dae(&model, &mut sim);
    check_dae_equations(&sim, 1.5 * vcrit, 2.0 * vcrit);
    sim.clear();
    instance.load_spice(&model, &mut sim);
    check_spice_equations(&sim, 1.5 * vcrit, 2.0 * vcrit);
    Ok(())
}

macro_rules! assert_approx_eq {
    ($val: expr, $expect: expr) => {
        let resist = $val;
        let resist_ref: f64 = $expect;
        if (resist - resist_ref).abs() / resist.min(resist_ref) >= 0.01 {
            float_cmp::assert_approx_eq!(f64, resist, resist_ref, epsilon = 1e-10)
        }
    };
}

fn test_noise() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    // skipping in CI for now as we don't have a toolchain there
    // currently
    const MFACTOR: f64 = 2.0;
    const PWR: f64 = 3.0;
    const EXP: f64 = 7.0;
    const V_AC: f64 = 13.0;

    // compile model and setup simulation
    let desc = test_descriptor(&openvaf_test_data("osdi").join("noise.va"))?;
    let model = desc.new_model();
    model.set_real_param(0, MFACTOR);
    model.set_real_param(1, PWR);
    model.set_real_param(2, EXP);
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    sim.set_voltage("a", V_AC);
    instance.eval(&model, &mut sim, EvalFlags::empty());
    for freq in 1..10 {
        let freq = freq as f64;
        instance.load_noise(&model, &mut sim, freq);
        let white_noise1 = MFACTOR * PWR * V_AC;
        let white_noise2 = MFACTOR * PWR * PWR * V_AC;
        let flickr_noise1 = MFACTOR * V_AC * PWR * PWR / (freq.powf(EXP));
        let flickr_noise2 = MFACTOR * PWR * PWR / (freq.powf(EXP * V_AC));
        assert_approx_eq!(sim.read_noise(0), white_noise1);
        assert_approx_eq!(sim.read_noise(1), white_noise2);
        assert_approx_eq!(sim.read_noise(2), flickr_noise1);
        assert_approx_eq!(sim.read_noise(3), flickr_noise2);
    }
    Ok(())
}

// Enhancement-2: indirect branch assignment `V(out) : V(pin,nin) == 0` (ideal op-amp).
// The implicit equation must be `V(pin,nin) = 0`, independent of V(out), and V(out) must
// follow the implicit unknown through the voltage branch.
fn indirect_opamp_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const SRC: &str = r#"`include "disciplines.vams"
module indirect_opamp(out, pin, nin);
    inout out, pin, nin;
    electrical out, pin, nin;
    analog
        V(out) : V(pin,nin) == 0;
endmodule
"#;
    let root_file: Utf8PathBuf =
        Utf8PathBuf::try_from(std::env::temp_dir())?.join("openvaf_indirect_opamp_test.va");
    std::fs::write(&root_file, SRC)?;
    let desc = compile_and_load(&root_file);
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
    const V_OUT: f64 = 0.7;
    const V_PIN: f64 = 1.3;
    const V_NIN: f64 = 0.2;
    const I_OUT: f64 = 2e-3;
    const V_IMPLICIT: f64 = 0.5;
    sim.set_voltage("out", V_OUT);
    sim.set_voltage("pin", V_PIN);
    sim.set_voltage("nin", V_NIN);
    sim.set_voltage("flow(out)", I_OUT);
    sim.set_voltage("implicit_equation_0", V_IMPLICIT);
    instance.eval(&model, &mut sim, EvalFlags::empty());
    instance.load_dae(&model, &mut sim);

    // KCL at out: the branch current flows out of the node
    assert_eq!(sim.read_residual("out"), (I_OUT, 0.0));
    assert_eq!(sim.read_residual("pin"), (0.0, 0.0));
    assert_eq!(sim.read_residual("nin"), (0.0, 0.0));
    // branch equation: V(out) follows the implicit unknown
    assert_approx_eq!(sim.read_residual("flow(out)").0, V_IMPLICIT - V_OUT);
    // implicit equation: V(pin,nin) - 0, independent of V(out)
    assert_approx_eq!(sim.read_residual("implicit_equation_0").0, V_PIN - V_NIN);

    assert_eq!(sim.read_jacobian("out", "flow(out)"), (1.0, 0.0));
    assert_eq!(sim.read_jacobian("flow(out)", "out"), (-1.0, 0.0));
    assert_eq!(sim.read_jacobian("flow(out)", "implicit_equation_0"), (1.0, 0.0));
    assert_eq!(sim.read_jacobian("implicit_equation_0", "pin"), (1.0, 0.0));
    assert_eq!(sim.read_jacobian("implicit_equation_0", "nin"), (-1.0, 0.0));
    // exactly the five entries above (index 0 is the ground placeholder)
    assert_eq!(sim.jacobian_info.len(), 6);
    Ok(())
}

// With full Verilog-A (`-s`) `@(initial_step)` / `@(final_step)` run their body only when the
// INITIAL_STEP / FINAL_STEP eval flag is set, and with a phase list only when one of the phases
// is the current analysis. With compact-model Verilog-A (no `-s`) the bodies run in every
// evaluation.
fn step_events_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const SRC: &str = r#"`include "disciplines.vams"
module step_events(a, b, c, e, d);
    inout a, b, c, e, d;
    electrical a, b, c, e, d;
    real x_any, x_ph, x_keep, x_fin;
    analog begin
        x_any = 1.0;
        x_ph = 1.0;
        x_fin = 1.0;
        @(initial_step)
            x_any = 2.0;
        @(initial_step("dc", "tran"))
            x_ph = 3.0;
        // hidden state with -s: set only in the initial step
        @(initial_step)
            x_keep = 5.0;
        @(final_step("tran"))
            x_fin = 7.0;
        I(a, d) <+ x_any * V(a, d);
        I(b, d) <+ x_ph * V(b, d);
        I(c, d) <+ x_keep * V(c, d);
        I(e, d) <+ x_fin * V(e, d);
    end
endmodule
"#;
    // (flags, expected x_any, expected x_ph, expected x_fin)
    let cases = [
        (EvalFlags::empty(), 1.0, 1.0, 1.0),
        (EvalFlags::ANALYSIS_TRAN, 1.0, 1.0, 1.0),
        (EvalFlags::INITIAL_STEP, 2.0, 1.0, 1.0),
        (EvalFlags::INITIAL_STEP | EvalFlags::ANALYSIS_DC, 2.0, 3.0, 1.0),
        (EvalFlags::INITIAL_STEP | EvalFlags::ANALYSIS_TRAN, 2.0, 3.0, 1.0),
        (EvalFlags::INITIAL_STEP | EvalFlags::ANALYSIS_NOISE, 2.0, 1.0, 1.0),
        (EvalFlags::FINAL_STEP, 1.0, 1.0, 1.0),
        (EvalFlags::FINAL_STEP | EvalFlags::ANALYSIS_DC, 1.0, 1.0, 1.0),
        (EvalFlags::FINAL_STEP | EvalFlags::ANALYSIS_TRAN, 1.0, 1.0, 7.0),
    ];
    let tmp_dir = Utf8PathBuf::try_from(std::env::temp_dir())?;

    for compact in [false, true] {
        let root_file = tmp_dir.join(format!("openvaf_step_events_compact_{compact}_test.va"));
        std::fs::write(&root_file, SRC)?;
        let libs = compile_and_load_modules(&root_file, compact);
        assert_eq!(libs.len(), 1);
        let desc = &libs[0];
        // set regardless of -s: without it the simulator may still signal the steps
        let step_flags = MODULEFLAG_INITIAL_STEP | MODULEFLAG_FINAL_STEP;
        assert_eq!(desc.module_flags & step_flags, step_flags, "compact={compact}");
        let compact_flag = if compact { MODULEFLAG_COMPACT } else { 0 };
        assert_eq!(desc.module_flags & MODULEFLAG_COMPACT, compact_flag, "compact={compact}");
        let model = desc.new_model();
        model.process_params()?;
        let mut instance = model.new_instance();
        let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
        let mut eval = |flags: EvalFlags| {
            sim.clear();
            instance.eval(&model, &mut sim, flags);
            instance.load_dae(&model, &mut sim);
            ["a", "b", "c", "e"].map(|node| sim.read_jacobian(node, node))
        };

        if !compact {
            // the accepted state starts at the initializer (0) and is never accepted here
            for (flags, x_any, x_ph, x_fin) in cases {
                let x_keep = if flags.contains(EvalFlags::INITIAL_STEP) { 5.0 } else { 0.0 };
                let expected = [(x_any, 0.0), (x_ph, 0.0), (x_keep, 0.0), (x_fin, 0.0)];
                assert_eq!(eval(flags), expected, "-s, {flags:?}");
            }
            // the value set in the initial step persists once it is accepted
            eval(EvalFlags::INITIAL_STEP);
            desc.accept(instance.data, model.data);
            assert_eq!(eval(EvalFlags::ANALYSIS_TRAN)[2], (5.0, 0.0), "-s, x_keep accepted");
        } else {
            for (flags, ..) in cases {
                let expected = [(2.0, 0.0), (3.0, 0.0), (5.0, 0.0), (7.0, 0.0)];
                assert_eq!(eval(flags), expected, "no -s, {flags:?}");
            }
        }
    }
    Ok(())
}

// With full Verilog-A (`-s`) the output of each slew() call site is hidden state. If dt != 0
// and $abstime != 0 its change from the accepted output is limited to [neg_rate*dt,
// pos_rate*dt] and its derivative is zero while limited. Otherwise it follows the input.
fn slew_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const SRC: &str = r#"`include "disciplines.vams"
module slew_test(a, b);
    inout a, b;
    electrical a, b;
    analog begin
        I(a) <+ slew(V(a), 1e3);
        I(b) <+ slew(V(b), 1e3, -2e3);
    end
endmodule
"#;
    let tmp_dir = Utf8PathBuf::try_from(std::env::temp_dir())?;
    let root_file = tmp_dir.join("openvaf_slew_test.va");
    std::fs::write(&root_file, SRC)?;
    let libs = compile_and_load_modules(&root_file, false);
    assert_eq!(libs.len(), 1);
    let desc = &libs[0];
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    // (abstime, dt, V(a) = V(b), expected I(a), dI(a)/dV(a), expected I(b), dI(b)/dV(b))
    let steps = [
        // operating point: follows the input
        (0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0),
        // rising by at most 1e3 * 1e-4 = 0.1
        (1e-4, 1e-4, 2.0, 1.1, 0.0, 1.1, 0.0),
        (2e-4, 1e-4, 2.0, 1.2, 0.0, 1.2, 0.0),
        // within the limits: follows the input
        (3e-4, 1e-4, 1.25, 1.25, 1.0, 1.25, 1.0),
        // falling by at most 1e3 * 1e-4 = 0.1 (a) and 2e3 * 1e-4 = 0.2 (b)
        (4e-4, 1e-4, 0.0, 1.15, 0.0, 1.05, 0.0),
    ];
    for (abstime, dt, v, ia, ga, ib, gb) in steps {
        sim.abstime = abstime;
        sim.dt = dt;
        sim.set_voltage("a", v);
        sim.set_voltage("b", v);
        sim.clear();
        instance.eval(&model, &mut sim, EvalFlags::ANALYSIS_TRAN);
        instance.load_dae(&model, &mut sim);
        assert_approx_eq!(sim.read_residual("a").0, ia);
        assert_approx_eq!(sim.read_residual("b").0, ib);
        assert_eq!(sim.read_jacobian("a", "a").0, ga, "t={abstime}");
        assert_eq!(sim.read_jacobian("b", "b").0, gb, "t={abstime}");
        desc.accept(instance.data, model.data);
    }
    Ok(())
}

// With full Verilog-A (`-s`) each last_crossing() call site keeps the times of the last
// rising/falling crossings (-1 if none) as hidden state. A crossing is detected if dt > 0 and
// the input changed its sign since the last accepted point (a zero has the sign of the last
// nonzero value). Its time is interpolated linearly.
fn last_crossing_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const SRC: &str = r#"`include "disciplines.vams"
module last_crossing_test(a, r, f);
    inout a, r, f;
    electrical a, r, f;
    analog begin
        I(a) <+ last_crossing(V(a));
        I(r) <+ last_crossing(V(r), 1);
        I(f) <+ last_crossing(V(f), -1);
    end
endmodule
"#;
    let tmp_dir = Utf8PathBuf::try_from(std::env::temp_dir())?;
    let root_file = tmp_dir.join("openvaf_last_crossing_test.va");
    std::fs::write(&root_file, SRC)?;
    let libs = compile_and_load_modules(&root_file, false);
    assert_eq!(libs.len(), 1);
    let desc = &libs[0];
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    // (abstime, dt, input, expected any, rising, falling crossing time)
    let steps = [
        // operating point: no crossings
        (0.0, 0.0, -1.0, -1.0, -1.0, -1.0),
        // rising from -1 to 1, crossing halfway
        (1e-4, 1e-4, 1.0, 0.5e-4, 0.5e-4, -1.0),
        // zero is not a crossing
        (2e-4, 1e-4, 0.0, 0.5e-4, 0.5e-4, -1.0),
        // falling from zero (last nonzero value positive), crossing at the last point
        (3e-4, 1e-4, -3.0, 2e-4, 0.5e-4, 2e-4),
        (4e-4, 1e-4, -1.0, 2e-4, 0.5e-4, 2e-4),
    ];
    for (abstime, dt, v, any, rising, falling) in steps {
        sim.abstime = abstime;
        sim.dt = dt;
        sim.set_voltage("a", v);
        sim.set_voltage("r", v);
        sim.set_voltage("f", v);
        sim.clear();
        instance.eval(&model, &mut sim, EvalFlags::ANALYSIS_TRAN);
        instance.load_dae(&model, &mut sim);
        assert_approx_eq!(sim.read_residual("a").0, any);
        assert_approx_eq!(sim.read_residual("r").0, rising);
        assert_approx_eq!(sim.read_residual("f").0, falling);
        desc.accept(instance.data, model.data);
    }
    Ok(())
}

// Enhancement-3: vector ports. A 4-bit DAC with a bus port followed by a scalar port, in
// non-ANSI and ANSI style. The OSDI terminals must be `d[0] d[1] d[2] d[3] out` (simulators
// bind instance terminals by position) and the output must be computed from the right bits.
fn bus_port_dac_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    const NON_ANSI: &str = r#"`include "disciplines.vams"
module dac4(d, out);
    input [0:3] d;
    output out;
    electrical [0:3] d;
    electrical out;
    parameter real vref = 1.0;
    analog V(out) <+ vref * (V(d[0]) + 2*V(d[1]) + 4*V(d[2]) + 8*V(d[3])) / 16;
endmodule
"#;
    const ANSI: &str = r#"`include "disciplines.vams"
module dac4(input electrical [0:3] d, output electrical out);
    parameter real vref = 1.0;
    analog V(out) <+ vref * (V(d[0]) + 2*V(d[1]) + 4*V(d[2]) + 8*V(d[3])) / 16;
endmodule
"#;
    for (style, src) in [("non_ansi", NON_ANSI), ("ansi", ANSI)] {
        let root_file: Utf8PathBuf = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf_bus_port_dac_{style}_test.va"));
        std::fs::write(&root_file, src)?;
        let desc = compile_and_load(&root_file);
        assert_eq!(desc.num_terminals, 5, "{style}");
        let model = desc.new_model();
        model.process_params()?;
        let mut instance = model.new_instance();
        let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
        // terminals in port order followed by the internal unknown of the voltage source
        let nodes: Vec<_> = sim.nodes.iter().copied().collect();
        assert_eq!(nodes, ["gnd", "d[0]", "d[1]", "d[2]", "d[3]", "out", "flow(out)"], "{style}");

        // code = 1 + 4 + 8 = 13
        const V_OUT: f64 = 0.25;
        for (bit, v) in ["d[0]", "d[1]", "d[2]", "d[3]"].into_iter().zip([1.0, 0.0, 1.0, 1.0]) {
            sim.set_voltage(bit, v);
        }
        sim.set_voltage("out", V_OUT);
        instance.eval(&model, &mut sim, EvalFlags::empty());
        instance.load_dae(&model, &mut sim);

        assert_approx_eq!(sim.read_residual("flow(out)").0, 13.0 / 16.0 - V_OUT);
        // each bit is read from its own terminal with weight 2^i / 16
        for (i, bit) in ["d[0]", "d[1]", "d[2]", "d[3]"].into_iter().enumerate() {
            assert_eq!(sim.read_residual(bit), (0.0, 0.0), "{style}");
            assert_eq!(
                sim.read_jacobian("flow(out)", bit),
                ((1 << i) as f64 / 16.0, 0.0),
                "{style}: {bit}"
            );
        }
        assert_eq!(sim.read_jacobian("flow(out)", "out"), (-1.0, 0.0), "{style}");
        assert_eq!(sim.read_jacobian("out", "flow(out)"), (1.0, 0.0), "{style}");
    }
    Ok(())
}

// Hierarchical slices must preserve individual bit identities all the way
// through OSDI code generation, not merely produce syntactically valid text.
fn hierarchy_bus_slices_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    const SRC: &str = r#"`include "disciplines.vams"
module weighted(p, out);
    input [0:1] p;
    output out;
    electrical [0:1] p;
    electrical out;
    analog V(out) <+ V(p[0]) + 10 * V(p[1]);
endmodule
module wrapper(a, forward, backward, reverse);
    input [0:3] a;
    output forward, backward, reverse;
    electrical [0:3] a;
    electrical forward, backward, reverse;
    weighted f(a[0:1], forward);
    weighted b(.p(a[2:3]), .out(backward));
    weighted r(a[3:2], reverse);
endmodule
module top(a, forward, backward, reverse);
    input [0:3] a;
    output forward, backward, reverse;
    electrical [0:3] a;
    electrical forward, backward, reverse;
    wrapper w(a, forward, backward, reverse);
endmodule
"#;
    let root_file =
        Utf8PathBuf::try_from(std::env::temp_dir())?.join("openvaf_hierarchy_bus_slices_test.va");
    std::fs::write(&root_file, SRC)?;
    let libs = compile_and_load_modules(&root_file, true);
    let desc = libs.iter().find(|desc| unsafe { load::osdi_str(desc.name) } == "top").unwrap();
    assert_eq!(desc.num_terminals, 7);
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
    for (i, value) in [1.0, 2.0, 3.0, 4.0].into_iter().enumerate() {
        sim.set_voltage(&format!("a[{i}]"), value);
    }
    instance.eval(&model, &mut sim, EvalFlags::empty());
    instance.load_dae(&model, &mut sim);
    for (out, expected, bit0, bit1) in [
        ("forward", 21.0, "a[0]", "a[1]"),
        ("backward", 43.0, "a[2]", "a[3]"),
        ("reverse", 34.0, "a[3]", "a[2]"),
    ] {
        let row = format!("flow({out})");
        assert_approx_eq!(sim.read_residual(&row).0, expected);
        assert_eq!(sim.read_jacobian(&row, bit0), (1.0, 0.0));
        assert_eq!(sim.read_jacobian(&row, bit1), (10.0, 0.0));
    }
    Ok(())
}

fn hierarchy_variable_width_slices_test() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    for width in [1, 3, 7, 17] {
        let terms: Vec<_> = (0..width).map(|i| format!("{} * V(p[{}])", i + 1, 8 + i)).collect();
        let src = format!(
            r#"`include "disciplines.vams"
module weighted(p, out);
    input [8:{}] p;
    output out;
    electrical [8:{}] p;
    electrical out;
    analog V(out) <+ {};
endmodule
module top(a, out);
    input [0:31] a;
    output out;
    electrical [0:31] a;
    electrical out;
    weighted w(.p(a[4:{}]), .out(out));
endmodule
"#,
            8 + width - 1,
            8 + width - 1,
            terms.join(" + "),
            4 + width - 1
        );
        let root_file = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf_hierarchy_slice_width_{width}_test.va"));
        std::fs::write(&root_file, src)?;
        let libs = compile_and_load_modules(&root_file, true);
        let desc = libs.iter().find(|desc| unsafe { load::osdi_str(desc.name) } == "top").unwrap();
        assert_eq!(desc.num_terminals, 33);
        let model = desc.new_model();
        model.process_params()?;
        let mut instance = model.new_instance();
        let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
        for i in 0..32 {
            sim.set_voltage(&format!("a[{i}]"), (i + 1) as f64);
        }
        instance.eval(&model, &mut sim, EvalFlags::empty());
        instance.load_dae(&model, &mut sim);
        // Child p[8+i] must read parent a[4+i], whose voltage is 5+i.
        let expected: f64 = (0..width).map(|i| ((i + 1) * (i + 5)) as f64).sum();
        assert_approx_eq!(sim.read_residual("flow(out)").0, expected);
        for i in 0..width {
            assert_eq!(
                sim.read_jacobian("flow(out)", &format!("a[{}]", 4 + i)),
                ((i + 1) as f64, 0.0)
            );
        }
    }
    Ok(())
}

fn test_arrays() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    let desc = test_descriptor(&openvaf_test_data("osdi").join("arrays.va"))?;
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    sim.set_voltage("p", 1.0);
    sim.set_voltage("n", 0.0);
    instance.eval(&model, &mut sim, EvalFlags::empty());
    instance.load_dae(&model, &mut sim);

    // G = gsum (13) + gx (8) = 21, with I(p,n) = G * V(p,n).
    float_cmp::assert_approx_eq!(f64, sim.read_residual("p").0, 21.0, epsilon = 1e-9);
    float_cmp::assert_approx_eq!(f64, sim.read_residual("n").0, -21.0, epsilon = 1e-9);
    float_cmp::assert_approx_eq!(f64, sim.read_jacobian("p", "p").0, 21.0, epsilon = 1e-9);
    Ok(())
}

/// `@(cross)` state retention: `state` is assigned only inside cross handlers, so
/// it must hold across timesteps. The mock simulator's `next_iter` swaps the
/// prev/next state arrays, exactly as a real simulator advances a timestep. We
/// drive the input high/low/dead-band and check the latched output is retained.
/// See `cross_latch.va`; residual at q equals `-state` (with V(q)=0).
fn test_cross_latch() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    let desc = test_descriptor(&openvaf_test_data("osdi").join("cross_latch.va"))?;
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    // Advance one timestep: swap prev/next state, re-apply the node voltages
    // (next_iter zeroes the solution), evaluate, and load the DAE residual.
    let step = |instance: &OsdiInstance,
                model: &OsdiModel,
                sim: &mut MockSimulation,
                vd: f64,
                first: bool| {
        if !first {
            sim.next_iter();
        }
        sim.set_voltage("q", 0.0);
        sim.set_voltage("d", vd);
        instance.eval(model, sim, EvalFlags::ENABLE_LIM | EvalFlags::INIT_LIM);
        instance.load_dae(model, sim);
        sim.read_residual("q").0
    };

    // d high -> latch sets state=1 (residual = -1).
    float_cmp::assert_approx_eq!(
        f64,
        step(&instance, &model, &mut sim, 1.0, true),
        -1.0,
        epsilon = 1e-9
    );
    // dead-band -> state 1 retained.
    float_cmp::assert_approx_eq!(
        f64,
        step(&instance, &model, &mut sim, 0.5, false),
        -1.0,
        epsilon = 1e-9
    );
    // d low -> latch clears state=0 (residual = 0).
    float_cmp::assert_approx_eq!(
        f64,
        step(&instance, &model, &mut sim, 0.0, false),
        0.0,
        epsilon = 1e-9
    );
    // dead-band -> state 0 retained.
    float_cmp::assert_approx_eq!(
        f64,
        step(&instance, &model, &mut sim, 0.5, false),
        0.0,
        epsilon = 1e-9
    );
    // d high again -> latch flips back to state=1.
    float_cmp::assert_approx_eq!(
        f64,
        step(&instance, &model, &mut sim, 1.0, false),
        -1.0,
        epsilon = 1e-9
    );
    Ok(())
}

/// Regression: `laplace_nd` with anonymous integer coefficient literals (the form
/// the LRM examples use) must compile without the optimizer panicking on mixed
/// int/float arithmetic. Compiling + loading the descriptor is enough to guard the
/// crash. See `laplace_nd_int.va`.
fn test_laplace_nd_int() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    test_descriptor(&openvaf_test_data("osdi").join("laplace_nd_int.va"))?;
    Ok(())
}

/// Vectored/bus ports: a port declared bare in the head and ranged in the body
/// (`input [0:3] in`) must expand to in[0]..in[3] and index correctly. The output
/// sums the four bits with distinct weights, so the loaded residual proves each bit
/// is a distinct node. See `vector_ports.va`.
fn test_vector_ports() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    let desc = test_descriptor(&openvaf_test_data("osdi").join("vector_ports.va"))?;
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    sim.set_voltage("out", 0.0);
    sim.set_voltage("in[0]", 1.0);
    sim.set_voltage("in[1]", 1.0);
    sim.set_voltage("in[2]", 1.0);
    sim.set_voltage("in[3]", 1.0);
    instance.eval(&model, &mut sim, EvalFlags::empty());
    instance.load_dae(&model, &mut sim);

    // residual(out) = V(out) - (1+2+3+4) = -10.
    float_cmp::assert_approx_eq!(f64, sim.read_residual("out").0, -10.0, epsilon = 1e-9);
    Ok(())
}

/// LRM 2.4 transition() Example 1 (QAM modulator): vectored input ports declared
/// bare in the head and ranged in the body, bus indexing, transition, $abstime.
/// Compile+load guard.
fn test_qam16() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    test_descriptor(&openvaf_test_data("osdi").join("qam16.va"))?;
    Ok(())
}

/// Retained `@(cross)` ARRAY state: each array element assigned inside a cross
/// handler must retain independently across timesteps. Drives the input
/// high/dead-band/low and checks both elements hold and flip via the prev/next
/// state swap. See `cross_array.va`; residual at q0/q1 equals -s[0]/-s[1].
fn test_cross_array() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    let desc = test_descriptor(&openvaf_test_data("osdi").join("cross_array.va"))?;
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    let step = |instance: &OsdiInstance,
                model: &OsdiModel,
                sim: &mut MockSimulation,
                vd: f64,
                first: bool| {
        if !first {
            sim.next_iter();
        }
        sim.set_voltage("q0", 0.0);
        sim.set_voltage("q1", 0.0);
        sim.set_voltage("d", vd);
        instance.eval(model, sim, EvalFlags::ENABLE_LIM | EvalFlags::INIT_LIM);
        instance.load_dae(model, sim);
        (sim.read_residual("q0").0, sim.read_residual("q1").0)
    };

    let check = |(a, b): (f64, f64), ea: f64, eb: f64| {
        float_cmp::assert_approx_eq!(f64, a, ea, epsilon = 1e-9);
        float_cmp::assert_approx_eq!(f64, b, eb, epsilon = 1e-9);
    };

    check(step(&instance, &model, &mut sim, 1.0, true), -1.0, -2.0); // set s=[1,2]
    check(step(&instance, &model, &mut sim, 0.5, false), -1.0, -2.0); // dead-band: retained
    check(step(&instance, &model, &mut sim, 0.0, false), 0.0, 0.0); // clear s=[0,0]
    check(step(&instance, &model, &mut sim, 0.5, false), 0.0, 0.0); // dead-band: retained
    check(step(&instance, &model, &mut sim, 1.0, false), -1.0, -2.0); // flips back
    Ok(())
}

/// Indirect branch assignment `V(out) : V(pin,nin) == 0` (ideal op-amp, issue #80).
/// Lowers to an implicit equation whose unknown drives `out` as a voltage source and
/// whose residual is the constraint `V(pin) - V(nin)`. The constraint residual (and
/// its Jacobian) is independent of the unknown, so we can check it on the isolated
/// device: with V(pin)=0.3, V(nin)=0.1 the `implicit_equation_0` row carries 0.2 with
/// d/dV(pin)=+1, d/dV(nin)=-1. See `opamp_indirect.va`.
fn test_indirect_opamp() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }

    let desc = test_descriptor(&openvaf_test_data("osdi").join("opamp_indirect.va"))?;
    let model = desc.new_model();
    model.process_params()?;
    let mut instance = model.new_instance();
    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;

    sim.set_voltage("out", 0.0);
    sim.set_voltage("pin", 0.3);
    sim.set_voltage("nin", 0.1);
    sim.set_voltage("implicit_equation_0", 0.7); // unknown; residual must not depend on it
    instance.eval(&model, &mut sim, EvalFlags::empty());
    instance.load_dae(&model, &mut sim);

    // constraint residual = V(pin) - V(nin) = 0.2, regardless of the unknown.
    float_cmp::assert_approx_eq!(
        f64,
        sim.read_residual("implicit_equation_0").0,
        0.2,
        epsilon = 1e-9
    );
    float_cmp::assert_approx_eq!(
        f64,
        sim.read_jacobian("implicit_equation_0", "pin").0,
        1.0,
        epsilon = 1e-9
    );
    float_cmp::assert_approx_eq!(
        f64,
        sim.read_jacobian("implicit_equation_0", "nin").0,
        -1.0,
        epsilon = 1e-9
    );
    Ok(())
}

/// LRM 2.4 transition() Example 2 (N-bit A/D converter), legal form (continuous
/// contributions outside the discrete @(cross) sampler). Exercises the whole new
/// stack at once: vector ports + genvar unroll + retained @(cross) array +
/// transition. Compile+load guard.
fn test_adc() -> Result<()> {
    if stdx::IS_CI && cfg!(windows) {
        return Ok(());
    }
    test_descriptor(&openvaf_test_data("osdi").join("adc.va"))?;
    Ok(())
}

fn random_loader_contract() -> Result<()> {
    use load::osdi_random::OsdiRandomTable;
    use std::process::Command;

    unsafe extern "C" fn normal(seed: i32, mean: f64, deviation: f64, mode: u32) -> f64 {
        seed as f64 + mean + deviation + mode as f64
    }
    let dir = std::env::temp_dir().join(format!("openvaf-random-loader-{}", stdx::unique_suffix()));
    std::fs::create_dir(&dir)?;
    let header_dir = project_root().join("openvaf/osdi/header");
    let size = std::mem::size_of::<OsdiRandomTable>();
    for (index, (present, size, missing_metadata, valid)) in [
        (false, 0, false, true),
        (true, size, false, true),
        (true, size + 8, false, true),
        (true, size - 1, false, false),
        (true, size, true, false),
    ]
    .into_iter()
    .enumerate()
    {
        let source = dir.join(format!("library{index}.c"));
        let library = dir.join(format!("library{index}.so"));
        std::fs::write(
            &source,
            format!(
                r#"
#include "osdi_0_5.h"
#include "osdi_random.h"
#include "stdlib.c"
osdi_log_ptr osdi_log = 0;
const uint32_t OSDI_VERSION_MAJOR = 0, OSDI_VERSION_MINOR = 5, OSDI_NUM_DESCRIPTORS = 0;
OsdiDescriptor OSDI_DESCRIPTORS[1];
#if {present}
#if !{missing_metadata}
const uint32_t OSDI_RANDOM_TABLE_SIZE = {size};
#endif
OsdiRandomTable OSDI_RANDOM_TABLE;
double probe(void) {{
    double value = -123.5;
    if (rdist_normal(&OSDI_RANDOM_TABLE, -7, 1.25, 2.5, OSDI_RANDOM_MODE_INSTANCE, &value)) return 100;
    return value;
}}
static int calls;
static double one(int32_t seed, double a, uint32_t mode) {{ calls++; return a; }}
static double two(int32_t seed, double a, double b, uint32_t mode) {{ calls++; return a + b; }}
int probe_arguments(void) {{
    OsdiRandomTable table = {{ .exponential = one, .poisson = one, .chi_square = one,
        .student_t = one, .uniform = two, .erlang = two }};
    double value = -123.5;
    if (!rdist_normal(NULL, 0, 0, 1, 0, &value) || !rdist_normal(&table, 0, 0, 1, 0, &value)) return 0;
    if (!rdist_uniform(&table, 0, 2, 2, 0, &value) || !rdist_uniform(&table, 0, 2, 1, 0, &value)
        || !rdist_exponential(&table, 0, 0, 0, &value) || !rdist_poisson(&table, 0, -1, 0, &value)
        || !rdist_chi_square(&table, 0, -1, 0, &value) || !rdist_t(&table, 0, 0, 0, &value)
        || !rdist_erlang(&table, 0, 0, 1, 0, &value) || !rdist_erlang(&table, 0, 1, 0, 0, &value)) return 0;
    if (calls || value != -123.5) return 0;
    return !rdist_uniform(&table, 0, -1, 0, 0, &value) && !rdist_exponential(&table, 0, 1, 0, &value)
        && !rdist_poisson(&table, 0, 1, 0, &value) && !rdist_chi_square(&table, 0, 1, 0, &value)
        && !rdist_t(&table, 0, 1, 0, &value) && !rdist_erlang(&table, 0, 1, 2, 0, &value)
        && value == 3 && calls == 6;
}}
#endif
"#,
                present = u8::from(present),
                missing_metadata = u8::from(missing_metadata)
            ),
        )?;
        let output = Command::new("cc")
            .args(["-shared", "-fPIC", "-std=c11"])
            .arg("-I")
            .arg(&header_dir)
            .arg("-I")
            .arg(header_dir.parent().unwrap())
            .arg(&source)
            .arg("-lm")
            .arg("-o")
            .arg(&library)
            .output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let result = unsafe {
            load::load_osdi_lib_with_random(Utf8Path::from_path(&library).unwrap(), |table| {
                assert!(table.normal.is_none());
                table.normal = Some(normal);
            })
        };
        assert_eq!(result.is_ok(), valid, "loader case {index}: {result:?}");
        if valid && present {
            let lib = unsafe { libloading::Library::new(&library)? };
            let probe = unsafe { lib.get::<unsafe extern "C" fn() -> f64>(b"probe\0")? };
            assert_eq!(unsafe { probe() }, -2.25);
            let arguments =
                unsafe { lib.get::<unsafe extern "C" fn() -> i32>(b"probe_arguments\0")? };
            assert_eq!(unsafe { arguments() }, 1);
        }
    }
    // Inputs are unique to this test and loaded images are retained by the mock loader.
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

fn normal_initializers() -> Result<()> {
    use load::osdi_random::OSDI_RANDOM_MODE_GLOBAL;
    assert_eq!(OSDI_RANDOM_MODE_GLOBAL, 0);
    assert_eq!(load::osdi_random::OSDI_RANDOM_MODE_INSTANCE, 1);
    thread_local! {
        static CALLS: std::cell::RefCell<Vec<(i32, f64, f64, u32)>> = const {
            std::cell::RefCell::new(Vec::new())
        };
    }
    unsafe extern "C" fn normal(seed: i32, mean: f64, deviation: f64, mode: u32) -> f64 {
        assert_eq!(mode, OSDI_RANDOM_MODE_GLOBAL);
        CALLS.with(|calls| calls.borrow_mut().push((seed, mean, deviation, mode)));
        mean + 0.25
    }
    for kind in ["model", "instance"] {
        let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf-normal-{}", stdx::unique_suffix()));
        std::fs::create_dir_all(&dir)?;
        let input = dir.join("normal.va");
        std::fs::write(
            &input,
            format!(
                r#"
            module normal;
                (* type="{kind}" *) parameter integer seed = -7;
                (* type="{kind}" *) parameter real a = $rdist_normal(seed, 1, 2.5);
                (* type="{kind}" *) parameter real b = $rdist_normal(-8, a, 0);
                (* type="{kind}" *) localparam real c = $rdist_normal(+9, b, -1);
                localparam integer local_seed = 10;
                (* type="{kind}" *) parameter real d = $rdist_normal(local_seed, c, 1);
                (* type="{kind}" *) parameter real result = d * 2;
            endmodule
        "#
            ),
        )?;
        let library = compile_modules(&input, true);
        let devices = unsafe {
            let lib = libloading::Library::new(library.as_str())?;
            assert!(lib.get::<*const u32>(b"OSDI_RANDOM_REQUIRED\0").is_err());
            assert!(lib.get::<*const u32>(b"OSDI_RANDOM_ABI_VERSION\0").is_err());
            load::load_osdi_lib_with_random(&library, |table| {
                assert!(
                    table.uniform.is_none() && table.normal.is_none() && table.erlang.is_none()
                );
                assert!(table.exponential.is_none() && table.poisson.is_none());
                assert!(table.chi_square.is_none() && table.student_t.is_none());
                table.normal = Some(normal);
            })?
        };
        let desc = &devices[0];
        let id = |name: &str| {
            desc.params()
                .iter()
                .position(|param| unsafe { load::osdi_str(*param.name) } == name)
                .unwrap() as u32
        };
        let model = desc.new_model();
        let mut instance = model.new_instance();
        CALLS.with(|calls| calls.borrow_mut().clear());
        model.process_params()?;
        CALLS.with(|calls| assert_eq!(calls.borrow().len(), 4));
        instance.process_params(&model, desc.num_terminals, 300.0)?;
        CALLS.with(|calls| {
            assert_eq!(
                &*calls.borrow(),
                &[(-7, 1.0, 2.5, 0), (-8, 1.25, 0.0, 0), (9, 1.5, -1.0, 0), (10, 1.75, 1.0, 0),]
            )
        });
        let flags = if kind == "instance" { load::ACCESS_FLAG_INSTANCE } else { 0 };
        let result = desc.access(instance.data, model.data, id("result"), flags) as *const f64;
        assert!(!result.is_null());
        assert_eq!(unsafe { *result }, 4.0);
    }
    Ok(())
}

fn normal_initializer_guards() -> Result<()> {
    thread_local! {
        static CALLS: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    unsafe extern "C" fn normal(seed: i32, mean: f64, _: f64, mode: u32) -> f64 {
        let count = CALLS.with(|calls| {
            let mut calls = calls.borrow_mut();
            calls.push(seed);
            calls.len()
        });
        assert_eq!(mode, load::osdi_random::OSDI_RANDOM_MODE_GLOBAL);
        mean + count as f64 * 0.25
    }
    for compact in [false, true] {
        for kind in ["model", "instance"] {
            let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
                .join(format!("openvaf-normal-guards-{}", stdx::unique_suffix()));
            std::fs::create_dir_all(&dir)?;
            let input = dir.join("guards.va");
            std::fs::write(
                &input,
                format!(
                    r#"
                `include "disciplines.vams"
                module guards(inout p, inout n);
                    electrical p, n;
                    (* type="{kind}" *) parameter integer choose = 1;
                    (* type="{kind}" *) parameter real provided = $rdist_normal(1, 10, 1);
                    (* type="{kind}" *) parameter real selected = choose
                        ? $rdist_normal(2, provided, 1) : $rdist_normal(3, provided, 1);
                    (* type="{kind}" *) parameter real both = choose && $rdist_normal(4, 0, 1);
                    (* type="{kind}" *) parameter real either = choose || $rdist_normal(5, 0, 1);
                    (* type="{kind}" *) parameter real pair =
                        $rdist_normal(6, 0, 1) + $rdist_normal(6, 0, 1);
                    (* type="{kind}" *) localparam real unused = $rdist_normal(7, 0, 1);
                    (* type="{kind}" *) parameter real result = selected + both + either + pair;
                    analog I(p,n) <+ V(p,n) * result;
                endmodule
            "#
                ),
            )?;
            let library = compile_modules(&input, compact);
            let devices = unsafe {
                load::load_osdi_lib_with_random(&library, |table| table.normal = Some(normal))?
            };
            let desc = &devices[0];
            let id = |name: &str| {
                desc.params()
                    .iter()
                    .position(|param| unsafe { load::osdi_str(*param.name) } == name)
                    .unwrap() as u32
            };
            for choose in [0, 1] {
                for given in ["default", "model", "instance"] {
                    if kind == "model" && given == "instance" {
                        continue;
                    }
                    let model = desc.new_model();
                    let mut instance = model.new_instance();
                    let flags = if kind == "instance" { load::ACCESS_FLAG_INSTANCE } else { 0 };
                    let choose_ptr =
                        desc.access(instance.data, model.data, id("choose"), load::ACCESS_FLAG_SET)
                            as *mut i32;
                    unsafe { *choose_ptr = choose };
                    if kind == "instance" {
                        let ptr = desc.access(
                            instance.data,
                            model.data,
                            id("choose"),
                            load::ACCESS_FLAG_INSTANCE | load::ACCESS_FLAG_SET,
                        ) as *mut i32;
                        unsafe { *ptr = choose };
                    }
                    if given != "default" {
                        let flags =
                            if given == "instance" { load::ACCESS_FLAG_INSTANCE } else { 0 };
                        let ptr = desc.access(
                            instance.data,
                            model.data,
                            id("provided"),
                            flags | load::ACCESS_FLAG_SET,
                        ) as *mut f64;
                        unsafe { *ptr = 20.0 };
                    }
                    let selected_seed = if choose == 0 { 3 } else { 2 };
                    let boolean_seed = if choose == 0 { 5 } else { 4 };
                    let mut expected = vec![selected_seed, boolean_seed, 6, 6, 7];
                    if given != "model" {
                        expected.insert(0, 1);
                    }
                    for _ in 0..2 {
                        CALLS.with(|calls| calls.borrow_mut().clear());
                        model.process_params()?;
                        if kind == "instance" {
                            instance.process_params(&model, desc.num_terminals, 300.0)?;
                        }
                        CALLS.with(|calls| assert_eq!(&*calls.borrow(), &expected));
                        let expected_value =
                            if given == "model" { 23.0 } else { 14.0 } + f64::from(choose);
                        let ptr = desc.access(instance.data, model.data, id("result"), flags)
                            as *const f64;
                        assert_eq!(unsafe { *ptr }, expected_value);
                        let mut sim =
                            instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
                        sim.set_voltage("p", 1.0);
                        sim.set_voltage("n", 0.0);
                        // mock_simulation runs setup; only the owning setup may draw again.
                        let count = CALLS.with(|calls| calls.borrow().len());
                        let runtime_value = unsafe { *ptr };
                        instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
                        instance.load_dae(&model, &mut sim);
                        CALLS.with(|calls| assert_eq!(calls.borrow().len(), count));
                        assert_eq!(sim.read_residual("p").0, runtime_value);
                    }
                }
            }
        }
    }
    Ok(())
}

fn instance_dependent_model_bounds() -> Result<()> {
    for compact in [false, true] {
        for assignment in [None, Some(".r = value;"), Some(".r = 5;")] {
            let source = match assignment {
                None => r#"
                    module base;
                        (* type="instance" *) parameter real limit = 10;
                        parameter real r = 5 from [0:limit] exclude limit - 1;
                    endmodule
                "#
                .to_owned(),
                Some(assignment) => format!(
                    r#"
                    module base;
                        parameter real limit = 10;
                        parameter real r = 5 from [0:limit] exclude limit - 1;
                    endmodule
                    paramset ps base;
                        parameter real value = 5;
                        (* type="instance" *) parameter real pi = 10;
                        .limit = pi;
                        {assignment}
                    endparamset
                    "#
                ),
            };
            let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
                .join(format!("openvaf-bounds-{}", stdx::unique_suffix()));
            std::fs::create_dir_all(&dir)?;
            let input = dir.join("bounds.va");
            std::fs::write(&input, source)?;
            let devices = compile_and_load_modules(&input, compact);
            assert_eq!(devices.len(), 1);
            let desc = &devices[0];
            let id = |name: &str| {
                desc.params()
                    .iter()
                    .position(|param| unsafe { load::osdi_str(*param.name) == name })
                    .unwrap() as u32
            };
            let model = desc.new_model();
            let value = if assignment == Some(".r = 5;") { 5.0 } else { 7.0 };
            if assignment.is_none() {
                model.set_real_param(id("r"), value);
            } else {
                model.set_real_param(id("value"), value);
            }
            model.process_params()?;
            let snapshot = unsafe {
                std::slice::from_raw_parts(model.data as *const u8, desc.model_size as usize)
                    .to_vec()
            };
            let mut instances = [model.new_instance(), model.new_instance()];
            for (index, limit, invalid) in [
                (0, 10.0, false),
                (1, 4.0, true),
                (0, 10.0, false),
                (1, value + 1.0, true),
                (1, 10.0, false),
            ] {
                let instance = &mut instances[index];
                let ptr = desc.access(
                    instance.data,
                    model.data,
                    id(if assignment.is_none() { "limit" } else { "pi" }),
                    load::ACCESS_FLAG_SET | load::ACCESS_FLAG_INSTANCE,
                ) as *mut f64;
                assert!(!ptr.is_null());
                unsafe { *ptr = limit };
                let result = instance.process_params(&model, desc.num_terminals, 300.0);
                assert_eq!(result.is_err(), invalid, "assignment={assignment:?}, limit={limit}");
                if invalid && assignment.is_none() {
                    assert!(result.unwrap_err().to_string().contains("parameter 'r'"));
                }
                assert_eq!(
                    unsafe {
                        std::slice::from_raw_parts(
                            model.data as *const u8,
                            desc.model_size as usize,
                        )
                    },
                    snapshot
                );
            }
        }
    }
    Ok(())
}

harness! {
    // TODO: run this in CI, somehow this test is flakey tough regarding the linker invocation (and really slow)
    Test::from_dir("integration", &integration_test, &ignore_dev_tests, &project_root().join("integration_tests")),
    // VACASK basic device models
    Test::from_dir_filtered("vacask", &vacask_test, &is_va_file, &ignore_dev_tests, &vacask_devices()),
    // VACASK SPICE models
    Test::from_dir_filtered("vacask_spice", &vacask_spice_test, &is_va_file, &ignore_dev_tests, &vacask_devices().join("spice")),
    // VACASK simplified SPICE models
    Test::from_dir_filtered("vacask_spice_sn", &vacask_spice_sn_test, &is_va_file, &ignore_dev_tests, &vacask_devices().join("spice/sn")),
    [
        Test::new("arrays", &test_arrays),
        Test::new("random_loader_contract", &random_loader_contract),
        Test::new("normal_initializers", &normal_initializers),
        Test::new("normal_setup_modes", &normal_setup_modes),
        Test::new("normal_nominal_without_callback", &normal_nominal_without_callback),
        Test::new("normal_paramset_setup", &normal_paramset_setup),
        Test::new("oomr_default", &oomr_default),
        Test::new("oomr_setup", &oomr_setup),
        Test::new("normal_initializer_guards", &normal_initializer_guards),
        Test::new("missing_random_callback", &missing_random_callback),
        Test::new("instance_dependent_model_bounds", &instance_dependent_model_bounds),
        Test::new("cross_latch", &test_cross_latch),
        Test::new("laplace_nd_int", &test_laplace_nd_int),
        Test::new("vector_ports", &test_vector_ports),
        Test::new("qam16", &test_qam16),
        Test::new("cross_array", &test_cross_array),
        Test::new("adc", &test_adc),
        Test::new("indirect_opamp_fork", &test_indirect_opamp),
        Test::new("$limit", &test_limit),
        Test::new("noise", &test_noise),
        Test::new("absdelay_maxdelay_offset", &absdelay_maxdelay_offset_test),
        Test::new("paramset_overloads_compile_independently", &paramset_overloads_compile_independently),
        Test::new("indirect_opamp", &indirect_opamp_test),
        Test::new("step_events", &step_events_test),
        Test::new("slew", &slew_test),
        Test::new("last_crossing", &last_crossing_test),
        Test::new("bus_port_dac", &bus_port_dac_test),
        Test::new("hierarchy_bus_slices", &hierarchy_bus_slices_test),
        Test::new("hierarchy_variable_width_slices", &hierarchy_variable_width_slices_test),
        Test::new("laplace_nd", &laplace::nd),
        Test::new("laplace_nd_array_vars", &laplace::nd_array_vars)
        // Disabled until the enhancement in brackets fixes the bug they expose:
        // integer coefficients crash the compiler (E214)
        // Test::new("laplace_nd_int_coeffs", &laplace::nd_int_coeffs),
        // Test::new("laplace_zp_int_roots", &laplace::zp_int_roots),
        // root vectors are not read as normalized (re, im) pairs (E31 + E395)
        // Test::new("laplace_zp_real", &laplace::zp_real),
        // Test::new("laplace_zp_complex", &laplace::zp_complex),
        // Test::new("laplace_zp_origin_zero", &laplace::zp_origin_zero),
        // Test::new("laplace_np", &laplace::np),
        // Test::new("laplace_zd", &laplace::zd),
        // the null argument `laplace_zp(x, , p)` is a syntax error (E453)
        // Test::new("laplace_zp_null_zeros", &laplace::zp_null_zeros)
    ]
}

fn missing_random_callback() -> Result<()> {
    let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
        .join(format!("openvaf-missing-random-{}", stdx::unique_suffix()));
    std::fs::create_dir(&dir)?;
    let input = dir.join("missing.va");
    std::fs::write(
        &input,
        r#"module missing;
        (* type="model" *) parameter real sample = $rdist_normal(1, 0, 1);
    endmodule"#,
    )?;
    let library = compile_modules(&input, true);
    let desc = &unsafe { load::load_osdi_lib(&library)? }[0];
    let sample_id = desc
        .params()
        .iter()
        .position(|param| unsafe { load::osdi_str(*param.name) } == "sample")
        .unwrap() as u32;
    for override_sample in [true, false] {
        let model = desc.new_model();
        if override_sample {
            let instance = model.new_instance();
            let sample = desc.access(instance.data, model.data, sample_id, load::ACCESS_FLAG_SET);
            unsafe { *sample.cast::<f64>() = 2.0 };
            model.process_params()?;
        } else {
            assert!(model.process_params().is_err());
        }
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn normal_setup_modes() -> Result<()> {
    thread_local! {
        static CALLS: std::cell::RefCell<Vec<(i32, f64, u32)>> = const {
            std::cell::RefCell::new(Vec::new())
        };
    }
    unsafe extern "C" fn normal(seed: i32, mean: f64, _: f64, mode: u32) -> f64 {
        CALLS.with(|calls| calls.borrow_mut().push((seed, mean, mode)));
        mean + f64::from(seed)
    }
    for compact in [false, true] {
        let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf-normal-modes-{}", stdx::unique_suffix()));
        std::fs::create_dir(&dir)?;
        let input = dir.join("modes.va");
        std::fs::write(
            &input,
            r#"module modes;
            (* type="instance" *) parameter real p = 3;
            (* type="instance" *) parameter real g =
                $rdist_normal(1, p, 1, "global") + p;
            (* type="instance" *) parameter real a = $rdist_normal(2, p, 1, "instance");
            parameter real b = 2*a;
            (* type="instance" *) parameter real c = 2*a;
            (* type="instance" *) parameter real pair =
                $rdist_normal(3, 0, 1) + $rdist_normal(3, 0, 1);
            (* type="instance" *) parameter real nested =
                $rdist_normal(5, 0, $rdist_normal(6, 0, 1), "instance");
            (* type="instance" *) parameter real skipped =
                0 ? $rdist_normal(7, 0, 1) : 9;
        endmodule"#,
        )?;
        let library = compile_modules(&input, compact);
        let devices = unsafe {
            load::load_osdi_lib_with_random(&library, |table| table.normal = Some(normal))?
        };
        let desc = &devices[0];
        let id = |name: &str| {
            desc.params()
                .iter()
                .position(|param| unsafe { load::osdi_str(*param.name) } == name)
                .unwrap() as u32
        };
        let model = desc.new_model();
        CALLS.with(|calls| calls.borrow_mut().clear());
        model.process_params()?;
        CALLS.with(|calls| {
            assert_eq!(&*calls.borrow(), &[(1, 3.0, 0), (3, 0.0, 0), (3, 0.0, 0), (6, 0.0, 0)])
        });
        for p in [10.0, 20.0] {
            let mut instance = model.new_instance();
            unsafe {
                *desc
                    .access(
                        instance.data,
                        model.data,
                        id("p"),
                        load::ACCESS_FLAG_INSTANCE | load::ACCESS_FLAG_SET,
                    )
                    .cast::<f64>() = p;
            }
            CALLS.with(|calls| calls.borrow_mut().clear());
            instance.process_params(&model, desc.num_terminals, 300.0)?;
            CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(2, p, 1), (5, 0.0, 1)]));
            for (name, flags, expected) in [
                ("g", load::ACCESS_FLAG_INSTANCE, 4.0 + p),
                ("a", load::ACCESS_FLAG_INSTANCE, p + 2.0),
                ("b", 0, 6.0),
                ("c", load::ACCESS_FLAG_INSTANCE, 2.0 * (p + 2.0)),
                ("pair", load::ACCESS_FLAG_INSTANCE, 6.0),
                ("nested", load::ACCESS_FLAG_INSTANCE, 5.0),
                ("skipped", load::ACCESS_FLAG_INSTANCE, 9.0),
            ] {
                assert_eq!(
                    unsafe {
                        *desc.access(instance.data, model.data, id(name), flags).cast::<f64>()
                    },
                    expected,
                    "{name}"
                );
            }
        }
        let model = desc.new_model();
        let mut instance = model.new_instance();
        for (name, value) in [("a", 8.0), ("g", 30.0)] {
            unsafe {
                *desc
                    .access(instance.data, model.data, id(name), load::ACCESS_FLAG_SET)
                    .cast::<f64>() = value;
            }
        }
        CALLS.with(|calls| calls.borrow_mut().clear());
        model.process_params()?;
        CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(3, 0.0, 0), (3, 0.0, 0), (6, 0.0, 0)]));
        for (name, value) in [("a", 9.0), ("g", 40.0)] {
            unsafe {
                *desc
                    .access(
                        instance.data,
                        model.data,
                        id(name),
                        load::ACCESS_FLAG_INSTANCE | load::ACCESS_FLAG_SET,
                    )
                    .cast::<f64>() = value;
            }
        }
        CALLS.with(|calls| calls.borrow_mut().clear());
        instance.process_params(&model, desc.num_terminals, 300.0)?;
        CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(5, 0.0, 1)]));
        for (name, flags, expected) in [
            ("g", load::ACCESS_FLAG_INSTANCE, 40.0),
            ("a", load::ACCESS_FLAG_INSTANCE, 9.0),
            ("b", 0, 16.0),
            ("c", load::ACCESS_FLAG_INSTANCE, 18.0),
        ] {
            assert_eq!(
                unsafe { *desc.access(instance.data, model.data, id(name), flags).cast::<f64>() },
                expected,
                "{name}"
            );
        }
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn normal_nominal_without_callback() -> Result<()> {
    let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
        .join(format!("openvaf-normal-nominal-{}", stdx::unique_suffix()));
    std::fs::create_dir(&dir)?;
    let input = dir.join("nominal.va");
    std::fs::write(
        &input,
        r#"module nominal;
        (* type="instance" *) parameter real a = $rdist_normal(1, 3, 1, "instance");
        parameter real b = 2*a;
    endmodule"#,
    )?;
    let library = compile_modules(&input, true);
    let devices = unsafe { load::load_osdi_lib(&library)? };
    let desc = &devices[0];
    let id = |name: &str| {
        desc.params()
            .iter()
            .position(|param| unsafe { load::osdi_str(*param.name) } == name)
            .unwrap() as u32
    };
    for given in ["none", "model", "instance"] {
        let model = desc.new_model();
        let mut instance = model.new_instance();
        if given == "model" {
            unsafe {
                *desc
                    .access(instance.data, model.data, id("a"), load::ACCESS_FLAG_SET)
                    .cast::<f64>() = 8.0;
            }
        }
        model.process_params()?;
        assert_eq!(
            unsafe { *desc.access(instance.data, model.data, id("b"), 0).cast::<f64>() },
            if given == "model" { 16.0 } else { 6.0 }
        );
        if given == "instance" {
            unsafe {
                *desc
                    .access(
                        instance.data,
                        model.data,
                        id("a"),
                        load::ACCESS_FLAG_INSTANCE | load::ACCESS_FLAG_SET,
                    )
                    .cast::<f64>() = 9.0;
            }
        }
        let result = instance.process_params(&model, desc.num_terminals, 300.0);
        assert_eq!(result.is_err(), given == "none");
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn oomr_default() -> Result<()> {
    let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
        .join(format!("openvaf-oomr-default-{}", stdx::unique_suffix()));
    std::fs::create_dir(&dir)?;
    let input = dir.join("paramset.va");
    std::fs::write(
        &input,
        r#"
        `include "disciplines.vams"
        module base(inout p, inout n);
            electrical p, n;
            parameter real x = 1.0;
            parameter real y = x + 1.0;
            analog I(p,n) <+ V(p,n)*y;
        endmodule
        module corner_res;
            localparam integer unit_scale = 1;
            localparam integer scale = unit_scale * 2;
            localparam real rsh_rsil = scale * 3.5;
        endmodule
        paramset ps base;
            parameter real R = 2.0;
            .x = R * corner_res.rsh_rsil;
        endparamset"#,
    )?;
    for compact in [false, true] {
        let descs = compile_and_load_modules(&input, compact);
        let desc = descs.iter().find(|desc| unsafe { load::osdi_str(desc.name) } == "ps").unwrap();
        let params: Vec<_> =
            desc.params().iter().map(|param| unsafe { load::osdi_str(*param.name) }).collect();
        assert_eq!(params, ["$mfactor", "R"]);
        let model = desc.new_model();
        model.process_params()?;
        let mut instance = model.new_instance();
        let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
        sim.set_voltage("p", 1.0);
        sim.set_voltage("n", 0.0);
        instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
        instance.load_dae(&model, &mut sim);
        assert_eq!(sim.read_residual("p").0, 15.0);
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn oomr_setup() -> Result<()> {
    use std::ffi::{c_char, CStr};
    use std::ptr::null_mut;

    use load::OsdiModel;
    const ACCESS_FLAG_OOMR: u32 = 8;

    #[repr(C)]
    struct OsdiOomrParam {
        name: *const c_char,
        ty: u32,
    }

    #[repr(C)]
    struct OsdiOomr {
        num_refs: u32,
        refs: *const OsdiOomrParam,
        num_exports: u32,
        exports: *const OsdiOomrParam,
    }
    const BIND: u32 = 16;
    const EXPORT: u32 = 32;
    #[repr(C)]
    struct Binding<T = f64> {
        context: *mut std::ffi::c_void,
        getter: unsafe extern "C" fn(*mut std::ffi::c_void) -> T,
    }
    struct Source {
        value: std::cell::Cell<f64>,
        calls: std::cell::Cell<usize>,
    }
    unsafe extern "C" fn get_real(context: *mut std::ffi::c_void) -> f64 {
        let source = &*context.cast::<Source>();
        source.calls.set(source.calls.get() + 1);
        source.value.get()
    }
    unsafe extern "C" fn get_integer(_: *mut std::ffi::c_void) -> i32 {
        -3
    }
    unsafe extern "C" fn get_string(_: *mut std::ffi::c_void) -> *const c_char {
        c"".as_ptr()
    }

    for compact in [false, true] {
        let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf-oomr-setup-{}", stdx::unique_suffix()));
        std::fs::create_dir(&dir)?;
        let input = dir.join("paramset.va");
        std::fs::write(
            &input,
            r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real x = 1.0;
                parameter real y = x + 1.0;
                parameter real z = 0.0;
                analog I(p,n) <+ V(p,n)*(y + z);
            endmodule
            module corner;
                localparam real scale = 2.5;
                localparam real a = scale * 2;
                localparam real b = 7.0;
                localparam integer count = 2;
                localparam string mode = "typ";
            endmodule
            module typed_base(inout p, inout n);
                electrical p, n;
                parameter integer count = 0;
                parameter string mode = "base";
                analog I(p,n) <+ V(p,n)*(1 + count + (mode == "typ" ? 10 : 20));
            endmodule
            paramset typed typed_base;
                (* type="instance" *) parameter integer offset = 0;
                .count = corner.count + offset;
                .mode = corner.mode;
            endparamset
            paramset ps base;
                (* type="instance" *) parameter real R = 2.0;
                .x = 3.0 * corner.b + corner.a;
                .z = R > 0.0 ? R * corner.a : 0.0;
            endparamset
            paramset ps base;
                (* type="instance" *) parameter real S = 1.0;
                .x = S * corner.b;
            endparamset
            paramset plain base;
                .x = 2.0;
            endparamset"#,
        )?;
        let path = compile_modules(&input, compact);
        let lib = unsafe { libloading::Library::new(path.as_str())? };
        let lookup = unsafe {
            lib.get::<unsafe extern "C" fn(*const OsdiDescriptor) -> *const OsdiOomr>(
                b"osdi_oomr\0",
            )?
        };
        let descs = unsafe { load_osdi_lib(&path)? };
        let mut consumer = None;
        for desc in descs {
            let params: Vec<_> =
                desc.params().iter().map(|param| unsafe { load::osdi_str(*param.name) }).collect();
            let extension = unsafe { lookup(desc).as_ref() };
            match (unsafe { load::osdi_str(desc.name) }, params.as_slice()) {
                ("typed", _) => {
                    let ext = extension.unwrap();
                    assert_eq!(ext.num_refs, 2);
                    let model = desc.new_model();
                    let run = || -> Result<f64> {
                        model.process_params()?;
                        let mut instance = model.new_instance();
                        let mut sim =
                            instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
                        sim.set_voltage("p", 1.0);
                        sim.set_voltage("n", 0.0);
                        instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
                        instance.load_dae(&model, &mut sim);
                        Ok(sim.read_residual("p").0)
                    };
                    assert_eq!(run()?, 13.0);
                    for i in 0..ext.num_refs {
                        let entry = unsafe { &*ext.refs.add(i as usize) };
                        let slot = desc.access(null_mut(), model.data, i, ACCESS_FLAG_OOMR | BIND);
                        assert!(!slot.is_null());
                        unsafe {
                            match (CStr::from_ptr(entry.name).to_bytes(), entry.ty) {
                                (b"corner.count", load::PARA_TY_INT) => slot
                                    .cast::<Binding<i32>>()
                                    .write(Binding { context: null_mut(), getter: get_integer }),
                                (b"corner.mode", load::PARA_TY_STR) => slot
                                    .cast::<Binding<*const c_char>>()
                                    .write(Binding { context: null_mut(), getter: get_string }),
                                other => panic!("unexpected typed reference: {other:?}"),
                            }
                        }
                    }
                    assert_eq!(run()?, 18.0);
                }
                ("ps", ["$mfactor", "R"]) => consumer = Some((desc, extension.unwrap())),
                ("ps", ["$mfactor", "S"]) => {
                    let extension = extension.unwrap();
                    assert_eq!(extension.num_refs, 1);
                    assert_eq!(
                        unsafe { CStr::from_ptr((*extension.refs).name) }.to_bytes(),
                        b"corner.b"
                    );
                    // This binding is used exclusively by an instance-side assignment.
                    let model = desc.new_model();
                    let source = Source { value: 3.0.into(), calls: 0.into() };
                    let slot = desc
                        .access(null_mut(), model.data, 0, ACCESS_FLAG_OOMR | BIND)
                        .cast::<Binding>();
                    assert!(!slot.is_null());
                    unsafe {
                        slot.write(Binding {
                            context: std::ptr::from_ref(&source).cast_mut().cast(),
                            getter: get_real,
                        });
                    }
                    model.process_params()?;
                    assert_eq!(source.calls.get(), 0);
                    let mut instance = model.new_instance();
                    let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
                    assert_eq!(source.calls.get(), 1);
                    instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
                    assert_eq!(source.calls.get(), 1);
                    assert!(desc.access(null_mut(), model.data, 0, ACCESS_FLAG_OOMR).is_null());
                }
                ("corner", _) => {
                    let ext = extension.unwrap();
                    assert_eq!(ext.num_exports, 5);
                    assert_eq!(ext.num_refs, 0);
                    assert!(!params.contains(&"a"));
                    let exports = unsafe { std::slice::from_raw_parts(ext.exports, 5) };
                    let id = exports
                        .iter()
                        .position(|p| unsafe { CStr::from_ptr(p.name) }.to_bytes() == b"a")
                        .unwrap() as u32;
                    let model = desc.new_model();
                    let read = || desc.access(null_mut(), model.data, id, EXPORT).cast::<f64>();
                    assert!(read().is_null());
                    assert!(desc
                        .access(null_mut(), model.data, id, EXPORT | load::ACCESS_FLAG_SET)
                        .is_null());
                    model.process_params()?;
                    assert_eq!(unsafe { read().as_ref() }, Some(&5.0));
                    for (i, entry) in exports.iter().enumerate() {
                        let ptr = desc.access(null_mut(), model.data, i as u32, EXPORT);
                        assert!(!ptr.is_null());
                        unsafe {
                            match CStr::from_ptr(entry.name).to_bytes() {
                                b"count" => assert_eq!(
                                    (entry.ty, *ptr.cast::<i32>()),
                                    (load::PARA_TY_INT, 2)
                                ),
                                b"mode" => {
                                    assert_eq!(entry.ty, load::PARA_TY_STR);
                                    assert_eq!(
                                        CStr::from_ptr(*ptr.cast::<*const c_char>()),
                                        c"typ"
                                    );
                                }
                                _ => assert_eq!(entry.ty, load::PARA_TY_REAL),
                            }
                        }
                    }
                    assert!(desc.access(null_mut(), model.data, 5, EXPORT).is_null());
                }
                ("ps", _) => panic!("unexpected parameters: {params:?}"),
                _ => assert!(extension.is_none()),
            }
        }
        assert_eq!(
            descs.iter().filter(|desc| unsafe { load::osdi_str(desc.name) } == "ps").count(),
            2
        );
        let (desc, extension) = consumer.unwrap();
        assert_eq!(extension.num_refs, 2);
        let refs = unsafe { std::slice::from_raw_parts(extension.refs, 2) };
        let mut a = None;
        let mut b = None;
        for (i, reference) in refs.iter().enumerate().rev() {
            assert_eq!(reference.ty, load::PARA_TY_REAL);
            match unsafe { CStr::from_ptr(reference.name) }.to_bytes() {
                b"corner.a" => a = Some(i),
                b"corner.b" => b = Some(i),
                name => panic!("unexpected dependency: {name:?}"),
            }
        }
        let (a, b) = (a.unwrap() as u32, b.unwrap() as u32);
        let access = |model: &OsdiModel, id, flags| {
            desc.access(null_mut(), model.data, id, ACCESS_FLAG_OOMR | flags).cast::<Binding>()
        };
        let bind = |model: &OsdiModel, id, source: &Source| {
            let ptr = access(model, id, BIND);
            assert!(!ptr.is_null());
            unsafe {
                ptr.write(Binding {
                    context: std::ptr::from_ref(source).cast_mut().cast(),
                    getter: get_real,
                })
            };
        };

        let first = Source { value: 0.0.into(), calls: 0.into() };
        let second = Source { value: 3.0.into(), calls: 0.into() };
        let model = desc.new_model();
        assert!(desc.access(null_mut(), null_mut(), a, ACCESS_FLAG_OOMR | BIND).is_null());
        assert!(access(&model, extension.num_refs, BIND).is_null());
        assert!(access(&model, a, BIND | load::ACCESS_FLAG_INSTANCE).is_null());
        assert!(access(&model, a, load::ACCESS_FLAG_SET).is_null());
        model.process_params()?;
        let residual = |model: &OsdiModel, instance_r: Option<f64>| -> Result<f64> {
            let mut instance = model.new_instance();
            if let Some(value) = instance_r {
                let id = desc
                    .params()
                    .iter()
                    .position(|p| unsafe { load::osdi_str(*p.name) } == "R")
                    .unwrap();
                let ptr = desc.access(
                    instance.data,
                    model.data,
                    id as u32,
                    load::ACCESS_FLAG_SET | load::ACCESS_FLAG_INSTANCE,
                );
                unsafe { ptr.cast::<f64>().write(value) };
            }
            let mut sim = instance.mock_simulation(model, desc.num_terminals, 300.0)?;
            sim.set_voltage("p", 1.0);
            sim.set_voltage("n", 0.0);
            instance.eval(model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
            instance.load_dae(model, &mut sim);
            Ok(sim.read_residual("p").0)
        };
        assert_eq!(residual(&model, None)?, 37.0);

        bind(&model, a, &first);
        model.process_params()?;
        assert_eq!(first.calls.get(), 1);
        let other_model = desc.new_model();
        bind(&other_model, b, &second);
        other_model.process_params()?;
        assert_eq!(residual(&other_model, None)?, 25.0);
        assert_eq!(residual(&other_model, Some(4.0))?, 35.0);
        assert_eq!(residual(&model, None)?, 22.0);
        assert_eq!(first.calls.get(), 2);

        model.process_params()?;
        assert_eq!(residual(&model, None)?, 22.0);
        assert_eq!(first.calls.get(), 4);
        assert_eq!(second.calls.get(), 1);
        first.value.set(4.0);
        assert_eq!(residual(&model, Some(0.0))?, 22.0);
        assert_eq!(first.calls.get(), 4, "untaken branch must skip the getter");
        // Only the instance expression sees the new value until model setup runs again.
        assert_eq!(residual(&model, None)?, 30.0);
        assert_eq!(first.calls.get(), 5);
        model.process_params()?;
        assert_eq!(residual(&model, None)?, 34.0);
        assert_eq!(first.calls.get(), 7);
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn normal_paramset_setup() -> Result<()> {
    thread_local! {
        static CALLS: std::cell::RefCell<Vec<(i32, f64, u32)>> = const {
            std::cell::RefCell::new(Vec::new())
        };
    }
    unsafe extern "C" fn normal(seed: i32, mean: f64, _: f64, mode: u32) -> f64 {
        CALLS.with(|calls| calls.borrow_mut().push((seed, mean, mode)));
        mean + f64::from(seed)
    }
    for compact in [false, true] {
        let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
            .join(format!("openvaf-normal-paramset-{}", stdx::unique_suffix()));
        std::fs::create_dir(&dir)?;
        let input = dir.join("paramset.va");
        std::fs::write(
            &input,
            r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real x = 1;
                parameter real z = x + $rdist_normal(4, x, 1, "global");
                analog I(p,n) <+ V(p,n)*z;
            endmodule
            paramset ps base;
                (* type="instance" *) parameter real offset = 3;
                (* type="instance" *) parameter real a = $rdist_normal(1, offset, 1);
                (* type="instance" *) parameter real b = $rdist_normal(2, offset, 1, "instance");
                .x = a + b + $rdist_normal(3, offset, 1, "global");
            endparamset
            paramset ps base;
                parameter real offset = 5;
                .x = $rdist_normal(6, offset, 1, "global");
            endparamset"#,
        )?;
        let library = compile_modules(&input, compact);
        let devices = unsafe {
            load::load_osdi_lib_with_random(&library, |table| table.normal = Some(normal))?
        };
        assert_eq!(devices.len(), 2);
        assert!(devices.iter().all(|device| unsafe { load::osdi_str(device.name) } == "ps"));
        let desc = &devices[0];
        let offset = desc
            .params()
            .iter()
            .position(|param| unsafe { load::osdi_str(*param.name) } == "offset")
            .unwrap() as u32;
        let model = desc.new_model();
        CALLS.with(|calls| calls.borrow_mut().clear());
        model.process_params()?;
        CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(1, 3.0, 0), (3, 3.0, 0), (4, 13.0, 0)]));
        for offset_value in [10.0, 20.0] {
            let mut instance = model.new_instance();
            unsafe {
                *desc
                    .access(
                        instance.data,
                        model.data,
                        offset,
                        load::ACCESS_FLAG_INSTANCE | load::ACCESS_FLAG_SET,
                    )
                    .cast::<f64>() = offset_value;
            }
            CALLS.with(|calls| calls.borrow_mut().clear());
            let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
            CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(2, offset_value, 1)]));
            sim.set_voltage("p", 1.0);
            sim.set_voltage("n", 0.0);
            instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
            instance.load_dae(&model, &mut sim);
            assert_eq!(sim.read_residual("p").0, offset_value + 29.0);
        }

        let desc = &devices[1];
        let model = desc.new_model();
        CALLS.with(|calls| calls.borrow_mut().clear());
        model.process_params()?;
        CALLS.with(|calls| assert_eq!(&*calls.borrow(), &[(6, 5.0, 0), (4, 11.0, 0)]));
        let mut instance = model.new_instance();
        let mut sim = instance.mock_simulation(&model, desc.num_terminals, 300.0)?;
        CALLS.with(|calls| assert_eq!(calls.borrow().len(), 2));
        sim.set_voltage("p", 1.0);
        sim.set_voltage("n", 0.0);
        instance.eval(&model, &mut sim, EvalFlags::CALC_RESIST_RESIDUAL);
        instance.load_dae(&model, &mut sim);
        assert_eq!(sim.read_residual("p").0, 26.0);
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

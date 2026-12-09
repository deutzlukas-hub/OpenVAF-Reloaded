use ahash::AHashMap;
pub use device_info::DeviceInfo;
use hir::{BranchWrite, CompilationDB, Node, Parameter};
use hir_lower::{
    CurrentKind, HiddenStateKey, HirInterner, ImplicitEquation, ParamKind, PlaceKind, SetupPhase,
};
use lasso::Rodeo;
use mir::{strip_optbarrier, Const, ControlFlowGraph, Function};
use mir_opt::{simplify_cfg, sparse_conditional_constant_propagation};
pub use module_info::{collect_modules, ModuleInfo};
pub use paramset_info::{collect_paramsets, HiddenParam, ParamsetInfo};
use stdx::impl_debug_display;

use crate::context::{Context, OptimiziationStage};
use crate::dae::DaeSystem;
use crate::init::Initialization;
use crate::node_collapse::NodeCollapse;
use crate::topology::Topology;

mod context;
pub mod dae;
mod device_info;
pub mod init;
mod module_info;
pub mod node_collapse;
mod noise;
mod paramset_info;
mod topology;

mod util;

// #[cfg(test)]
// mod tests;

#[derive(PartialEq, Eq, Clone, Copy, Hash)]
pub enum SimUnknownKind {
    KirchoffLaw(Node),
    Current(CurrentKind),
    Implicit(ImplicitEquation),
}

impl_debug_display! {
    match SimUnknownKind{
        SimUnknownKind::KirchoffLaw(node) => "{node:?}";
        SimUnknownKind::Current(curr) => "br[{curr:?}]";
        SimUnknownKind::Implicit(node) => "{node}";
    }
}

pub struct CompiledModule<'a> {
    pub info: DeviceInfo<'a>,
    pub dae_system: DaeSystem,
    pub eval: Function,
    pub intern: HirInterner,
    pub init: Initialization,
    pub model_param_setup: Function,
    pub model_param_intern: HirInterner,
    pub node_collapse: NodeCollapse,
    /// Values that must be kept between evaluations: detected variables and
    /// `slew()` outputs (empty unless compiled with full Verilog-A semantics)
    pub hidden_state: Vec<HiddenStateKey>,
    /// Proven hidden parameter constants from optimized setup MIR.
    pub hidden_param_constants: AHashMap<Parameter, Const>,
    /// Compiled as a compact model (without full Verilog-A semantics, `-s`)
    pub compact: bool,
}

pub fn print_module(
    pfx: &str,
    db: &CompilationDB,
    module: &ModuleInfo,
    dae_system: &DaeSystem,
    init: &Initialization,
) {
    let m = module.module;

    println!("{pfx}Module: {:?}", m.name(&db));
    println!("{pfx}Ports: {:?}", m.ports(&db));
    println!("{pfx}Internal nodes: {:?}", m.internal_nodes(&db));

    let dae_str = format!("{dae_system:#?}");
    println!("{pfx}{}", dae_str);
    println!("");

    println!("Cached values during instance setup");
    init.cached_vals.iter().for_each(|(val, slot)| {
        println!("  {:?} -> {:?}", val, slot);
    });
    init.cache_slots.iter_enumerated().for_each(|(slot, (cls, ty))| {
        println!("  {:?} -> {:?} {:?}", slot, cls, ty);
    });
}

pub fn print_intern(pfx: &str, db: &CompilationDB, intern: &HirInterner) {
    println!("{pfx}Parameters:");
    intern.params.iter().for_each(|(p, val)| {
        print!("{pfx}  {:?}", p);
        match p {
            ParamKind::Param(param) => {
                println!("{pfx} .. {:?} -> {:?}", param.name(db), val);
            }
            ParamKind::ParamGiven { param } => {
                println!("{pfx} .. {:?} -> {:?}", param.name(db), val);
            }
            ParamKind::Voltage { hi, lo } => {
                if lo.is_some() {
                    print!("{pfx} .. V({:?},{:?})", hi.name(db), lo.unwrap().name(db));
                } else {
                    print!("{pfx} .. V({:?})", hi.name(db));
                }
                println!(" -> {:?}", val);
            }
            ParamKind::Current(ck) => match ck {
                CurrentKind::Branch(br) => {
                    println!("{pfx} .. {:?} -> {:?}", br.name(db), val);
                }
                CurrentKind::Unnamed { hi, lo } => {
                    if lo.is_some() {
                        print!("{pfx} .. I({:?},{:?})", hi.name(db), lo.unwrap().name(db));
                    } else {
                        print!("{pfx} .. I({:?})", hi.name(db));
                    }
                    println!(" -> {:?}", val);
                }
                CurrentKind::Port(n) => {
                    println!("{pfx} .. {:?} -> {:?}", n.name(db), val);
                }
            },
            ParamKind::HiddenState(HiddenStateKey::Var(var)) => {
                println!("{pfx} .. {:?} -> {:?}", var.name(db), val);
            }
            // ParamKind::ImplicitUnknown
            ParamKind::PortConnected { port } => {
                println!("{pfx} .. {:?} -> {:?}", port.name(db), val);
            }
            _ => {
                println!("{pfx} -> {:?}", val);
            }
        }
    });
    println!("");

    println!("{pfx}Outputs:");
    intern.outputs.iter().for_each(|(p, val)| {
        if val.is_some() {
            println!("{pfx}  {:?} -> {:?}", p, val.unwrap());
        } else {
            println!("{pfx}  {:?} -> None", p);
        }
    });
    println!("");

    println!("{pfx}Tagged reads:");
    intern.tagged_reads.iter().for_each(|(val, var)| {
        println!("{pfx}  {:?} -> {:?}", val, var);
    });
    println!("");

    println!("{pfx}Implicit equations:");
    for (i, &iek) in intern.implicit_equations.iter().enumerate() {
        println!("{pfx}  {:?} : {:?}", i, iek);
    }
}

pub fn print_mir(literals: &Rodeo, func: &Function) {
    println!("{}", func.print(&literals));
}

impl<'a> CompiledModule<'a> {
    pub fn new_from_module(
        db: &CompilationDB,
        module: &'a ModuleInfo,
        literals: &mut Rodeo,
        dump_unopt_mir: bool,
        dump_mir: bool,
        compact: bool,
        dump_hs: bool,
    ) -> CompiledModule<'a> {
        Self::compile(
            db,
            DeviceInfo::Module(module),
            literals,
            dump_unopt_mir,
            dump_mir,
            compact,
            dump_hs,
        )
    }

    pub fn new_from_paramset(
        db: &CompilationDB,
        paramset: &'a ParamsetInfo,
        base: &'a ModuleInfo,
        literals: &mut Rodeo,
        dump_unopt_mir: bool,
        dump_mir: bool,
        compact: bool,
        dump_hs: bool,
    ) -> CompiledModule<'a> {
        debug_assert_eq!(paramset.base_module, base.module);
        Self::compile(
            db,
            DeviceInfo::Paramset(paramset, base),
            literals,
            dump_unopt_mir,
            dump_mir,
            compact,
            dump_hs,
        )
    }

    fn compile(
        db: &CompilationDB,
        device: DeviceInfo<'a>,
        literals: &mut Rodeo,
        dump_unopt_mir: bool,
        dump_mir: bool,
        compact: bool,
        dump_hs: bool,
    ) -> CompiledModule<'a> {
        let hidden_given = paramset_info::hidden_param_given(device.hidden_params());
        let mut deferred_bounds_checks = instance_bounds_checks(db, device, literals);
        // Build MIR for model setup first. Its proven constant outputs for
        // hidden base-module parameters are used to optimize eval.
        let model_hidden = paramset_info::model_setup_hidden_params(db, device.hidden_params());
        // Model-side projections support global draws, not final instance bounds.
        for hidden in device.hidden_params().iter().filter(|hidden| hidden.is_instance) {
            if model_hidden.iter().any(|(param, _)| *param == hidden.param)
                && !deferred_bounds_checks.contains(&hidden.param)
            {
                deferred_bounds_checks.push(hidden.param);
            }
        }
        let model_params: Vec<_> = device
            .params()
            .keys()
            .copied()
            .chain(model_hidden.iter().map(|(param, _)| *param))
            .collect();
        let mut model_param_setup = Function::default();
        let mut model_param_intern = HirInterner::default();
        model_param_intern.insert_param_init(
            db,
            &mut model_param_setup,
            literals,
            false,
            true,
            &model_params,
            &model_hidden,
            &deferred_bounds_checks,
            SetupPhase::Model,
        );
        model_param_intern.substitute_param_given(&mut model_param_setup, &hidden_given);
        let mut model_cfg = ControlFlowGraph::new();
        model_cfg.compute(&model_param_setup);
        simplify_cfg(&mut model_param_setup, &mut model_cfg);
        sparse_conditional_constant_propagation(&mut model_param_setup, &model_cfg);
        simplify_cfg(&mut model_param_setup, &mut model_cfg);
        debug_assert!(model_param_setup.validate());
        // Public default outputs do not prove a configurable parameter constant.
        // Extract only hidden model outputs; shared literal interning keeps
        // string constants valid when transferred into eval.
        let mut hidden_param_constants = AHashMap::new();
        for &(param, _) in &model_hidden {
            if device
                .hidden_params()
                .iter()
                .any(|hidden| hidden.param == param && hidden.is_instance)
            {
                continue;
            }
            // Output barriers keep handles stable while SCCP replaces values.
            let value = model_param_intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked();
            let value = strip_optbarrier(&model_param_setup, value);
            if let Some(constant) = model_param_setup.dfg.value_def(value).as_const() {
                hidden_param_constants.insert(param, constant);
            }
        }

        // full Verilog-A semantics (hidden state, events) unless compiling a compact model
        let hidden_vars = if compact {
            Vec::new()
        } else {
            Context::detect_hidden_state(
                db,
                literals,
                &device,
                &hidden_param_constants,
                &hidden_given,
            )
        };

        // Build MIR for eval
        let mut cx = Context::new(db, literals, device, &hidden_vars, compact);

        // slew() and last_crossing() state is always hidden state
        let mut hidden_state: Vec<_> = hidden_vars.into_iter().map(HiddenStateKey::Var).collect();
        hidden_state.extend(cx.intern.params.raw.keys().filter_map(|kind| match *kind {
            ParamKind::HiddenState(
                key @ (HiddenStateKey::Slew(_) | HiddenStateKey::LastCrossing(..)),
            ) => Some(key),
            _ => None,
        }));
        if dump_hs {
            println!("Hidden state of {}", device.name(db));
            for key in &hidden_state {
                match *key {
                    HiddenStateKey::Var(var) => println!("  {}", var.name(db)),
                    HiddenStateKey::Slew(i) => println!("  slew #{i}"),
                    HiddenStateKey::LastCrossing(i, slot) => {
                        println!("  last_crossing #{i} {slot:?}")
                    }
                }
            }
        }

        if dump_unopt_mir {
            println!("Unoptimized MIR (no DAE) of {}", device.name(db));
            print_mir(literals, &cx.func);
        }

        // Some basic optimization
        cx.intern.substitute_param_given(&mut cx.func, &hidden_given);
        cx.intern.substitute_param_constants(&mut cx.func, &hidden_param_constants);
        cx.compute_outputs(true);
        cx.compute_cfg();
        cx.optimize(OptimiziationStage::Initial);
        debug_assert!(cx.func.validate());

        // Add extra stuff needed for evaluating the DAE system
        let topology = Topology::new(&mut cx);
        debug_assert!(cx.func.validate());
        let mut dae_system = DaeSystem::new(&mut cx, topology);

        if dump_unopt_mir {
            println!("Partially optimized MIR (with DAE) of {}", device.name(db));
            print_mir(literals, &cx.func);
        }

        debug_assert!(cx.func.validate());

        // Optimization
        cx.compute_cfg();
        let gvn = cx.optimize(OptimiziationStage::PostDerivative);
        dae_system.sparsify(&mut cx);
        debug_assert!(cx.func.validate());

        // Instance setup MIR - a copy of module MIR where only those instructions
        // are kept that do not depend on op.
        // This removes all instructions that do not depend on op from module MIR.
        cx.refresh_op_dependent_insts();
        let mut init = Initialization::new(&mut cx, gvn);
        // Build node collapse pairs
        let node_collapse = NodeCollapse::new(&init, &dae_system, &cx);
        debug_assert!(cx.func.validate());
        debug_assert!(init.func.validate());

        // Keep instance hidden bindings in base declaration order.
        let inst_hidden: Vec<_> = device
            .hidden_params()
            .iter()
            .filter(|hidden| hidden.is_instance)
            .map(|hidden| (hidden.param, hidden.assignment))
            .collect();
        // TODO: refactor param intilization to use tables
        // Make a list of instance parameters
        let inst_params: Vec<_> = device
            .params()
            .iter()
            .filter_map(|(param, info)| info.is_instance.then_some(*param))
            .chain(inst_hidden.iter().map(|(param, _)| *param))
            .collect();
        // Prepending initialization afterward binds these checks to initialized instance values.
        init.intern.insert_param_bounds_checks(
            db,
            &mut init.func,
            literals,
            &deferred_bounds_checks,
        );
        // Add initialization of instance parameters
        init.intern.insert_param_init(
            db,
            &mut init.func,
            literals,
            false,
            true,
            &inst_params,
            &inst_hidden,
            &deferred_bounds_checks,
            SetupPhase::Instance,
        );
        init.intern.substitute_param_given(&mut init.func, &hidden_given);
        init.intern.substitute_param_constants(&mut init.func, &hidden_param_constants);
        // Parameter bindings are inserted after init extraction/optimization.
        // Fold their expressions and dependency chains just as in model setup.
        cx.cfg.compute(&init.func);
        simplify_cfg(&mut init.func, &mut cx.cfg);
        sparse_conditional_constant_propagation(&mut init.func, &cx.cfg);
        simplify_cfg(&mut init.func, &mut cx.cfg);
        debug_assert!(init.func.validate());

        for &(param, _) in &inst_hidden {
            let value = init.intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked();
            let value = strip_optbarrier(&init.func, value);
            if let Some(constant) = init.func.dfg.value_def(value).as_const() {
                hidden_param_constants.insert(param, constant);
            }
        }

        if dump_mir {
            println!("Optimized model setup MIR of {}", device.name(db));
            print_mir(literals, &model_param_setup);
            println!();

            println!("Optimized instance setup MIR of {}", device.name(db));
            print_mir(literals, &init.func);
            println!();

            println!("Optimized evaluation MIR of {}", device.name(db));
            print_mir(literals, &cx.func);
            println!();
        }

        CompiledModule {
            eval: cx.func,
            intern: cx.intern,
            info: device,
            dae_system,
            init,
            model_param_intern,
            model_param_setup,
            node_collapse,
            hidden_state,
            hidden_param_constants,
            compact,
        }
    }
}

fn instance_bounds_checks(
    db: &CompilationDB,
    device: DeviceInfo<'_>,
    literals: &mut Rodeo,
) -> Vec<Parameter> {
    let is_instance = |param| {
        device.params().get(&param).is_some_and(|info| info.is_instance)
            || device
                .hidden_params()
                .iter()
                .any(|hidden| hidden.param == param && hidden.is_instance)
    };
    let hidden_given = paramset_info::hidden_param_given(device.hidden_params());
    device
        .params()
        .keys()
        .copied()
        .chain(device.hidden_params().iter().map(|hidden| hidden.param))
        .filter(|&param| {
            if param.bounds(db).is_empty() {
                return false;
            }
            // Inspect optimized checks to include function/alias reads but exclude dead dependencies.
            let mut func = Function::default();
            let mut intern = HirInterner::default();
            intern.insert_param_bounds_checks(db, &mut func, literals, &[param]);
            intern.substitute_param_given(&mut func, &hidden_given);
            let mut cfg = ControlFlowGraph::new();
            cfg.compute(&func);
            simplify_cfg(&mut func, &mut cfg);
            sparse_conditional_constant_propagation(&mut func, &cfg);
            simplify_cfg(&mut func, &mut cfg);
            intern.params.iter().any(|(kind, &value)| {
                !func.dfg.value_dead(value)
                    && match *kind {
                        ParamKind::Param(dep) | ParamKind::ParamGiven { param: dep } => {
                            dep != param && is_instance(dep)
                        }
                        ParamKind::Temperature | ParamKind::PortConnected { .. } => true,
                        _ => false,
                    }
            })
        })
        .collect()
}

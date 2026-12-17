use core::ptr::NonNull;

use hir_lower::{CallBackKind, HiddenStateKey, HirInterner, ParamInfoKind, ParamKind, PlaceKind};
use llvm_sys::core::{
    LLVMAppendBasicBlockInContext, LLVMBuildBr, LLVMBuildCondBr, LLVMBuildRetVoid, LLVMConstNull,
    LLVMCreateBuilderInContext, LLVMDisposeBuilder, LLVMGetInsertBlock, LLVMGetLastInstruction,
    LLVMGetParam, LLVMPositionBuilder, LLVMPositionBuilderAtEnd,
};
use llvm_sys::prelude::LLVMBasicBlockRef;
use llvm_sys::LLVMIntPredicate::LLVMIntSLT;
use llvm_sys::LLVMValue;
use mir::ControlFlowGraph;
use mir_llvm::{
    Builder, BuilderVal, BuiltCallbackFun, CallbackFun, CodegenCx, InlineCallbackBuilder, UNNAMED,
};
use sim_back::SimUnknownKind;

use crate::bitfield::is_flag_set;
use crate::compilation_unit::{general_callbacks, OsdiCompilationUnit};
use crate::inst_data::OsdiInstanceParam;
use crate::metadata::osdi_0_5::INIT_HIDDEN_STATE;

use std::collections::HashMap;

struct VoidAbortCallback;

impl<'ll> InlineCallbackBuilder<'ll> for VoidAbortCallback {
    fn build_inline(
        &self,
        builder: &Builder<'_, '_, 'll>, // Keep as &Builder (immutable reference)
        state: &Box<[&'ll llvm_sys::LLVMValue]>,
        _args: &[&'ll llvm_sys::LLVMValue],
    ) -> &'ll llvm_sys::LLVMValue {
        let cx = builder.cx; // cx is immutable and safe to access
        unsafe {
            // Cast &Builder to *mut Builder to allow field access
            let builder_ptr = builder as *const Builder<'_, '_, 'll> as *mut Builder<'_, '_, 'll>;

            // Access llbuilder field and cast to *mut LLVMBuilder
            let llbuilder = (*builder_ptr).llbuilder as *mut llvm_sys::LLVMBuilder;

            // state[0] .. ret_flags value
            // state[1] .. pointer where to store it at exit
            // state[2] .. llfunc prototype

            // Store ret_flags in flags field
            let ret_flags = builder.load(cx.ty_int(), state[0]);
            builder.store(state[1], ret_flags);

            // Create return and continue blocks
            let ret_block = LLVMAppendBasicBlockInContext(
                NonNull::from(cx.llcx).as_ptr(),
                NonNull::from(state[2]).as_ptr(),
                UNNAMED,
            );
            let cont_block = LLVMAppendBasicBlockInContext(
                NonNull::from(cx.llcx).as_ptr(),
                NonNull::from(state[2]).as_ptr(),
                UNNAMED,
            );

            // Branch always to return block
            let cond = cx.const_bool(true);
            LLVMBuildCondBr(
                llbuilder, // Use the raw pointer directly
                NonNull::from(cond).as_ptr(),
                ret_block,
                cont_block,
            );

            // Add ret_void to return block
            LLVMPositionBuilderAtEnd(llbuilder, ret_block);
            LLVMBuildRetVoid(llbuilder); // Use raw LLVM function instead of builder.ret_void()

            // Position builder at start of continue block (will be discarded after optimization)
            LLVMPositionBuilderAtEnd(llbuilder, cont_block);
        }
        cx.const_int(0)
    }

    fn return_type(
        &self,
        builder: &Builder<'_, '_, 'll>,
        _state: &Box<[&'ll llvm_sys::LLVMValue]>,
    ) -> &'ll llvm_sys::LLVMType {
        builder.cx.ty_int()
    }
}

pub(crate) fn hidden_param_bounds_message(paramset: &str, parameter: &str) -> String {
    format!("base module parameter `{parameter}` is out of bounds in paramset `{paramset}`")
}

impl<'ll> OsdiCompilationUnit<'_, '_, 'll> {
    fn parameter_reader(
        &self,
        param: hir::Parameter,
        model: &'ll LLVMValue,
        builder: &mut Builder<'_, '_, 'll>,
    ) -> CallbackFun<'ll> {
        let cx = self.cx;
        let slot = self.module.oomr_imports.get_index_of(&param).unwrap();
        let binding = self.model_data.oomr_binding_loc(cx, model, slot);
        let ty = param.ty(self.db);
        let reader = match ty {
            hir::Type::Real => "oomr_read_real",
            hir::Type::Integer => "oomr_read_integer",
            hir::Type::String => "oomr_read_string",
            _ => unreachable!("unsupported OOMR type {ty:?}"),
        };
        let ty = crate::lltype(&ty, cx);
        CallbackFun::Prebuilt(BuiltCallbackFun {
            fun_ty: cx.ty_func(&[cx.ty_ptr(), ty], ty),
            fun: cx.get_func_by_name(reader).unwrap(),
            state: Box::new([unsafe { &*binding.to_ptr(builder.llbuilder) }]),
            num_state: 0,
        })
    }

    fn bind_oomr_exports(
        &self,
        intern: &HirInterner,
        model: &'ll LLVMValue,
        builder: &mut Builder<'_, '_, 'll>,
    ) {
        let cx = self.cx;
        for &param in &self.module.oomr_exports {
            if let Some(index) = intern.params.index(&ParamKind::Param(param)) {
                builder.params[index] = self
                    .model_data
                    .hidden_param_loc(&self.inst_data, cx, param, model)
                    .unwrap()
                    .into();
            }
            if let Some(index) = intern.params.index(&ParamKind::ParamGiven { param }) {
                builder.params[index] = cx.const_bool(false).into();
            }
        }
    }

    fn mark_collapsed(&self) -> (&'ll llvm_sys::LLVMValue, &'ll llvm_sys::LLVMType) {
        let OsdiCompilationUnit { inst_data, cx, .. } = self;
        let fn_type = cx.ty_func(&[cx.ty_ptr(), cx.ty_int()], cx.ty_void());
        let name = &format!("collapse_{}", &self.module.sym);
        let llfunc = cx.declare_int_c_fn(name, fn_type);

        // Debug: Building constants and function
        unsafe {
            // Debug: Building constants
            let entry = LLVMAppendBasicBlockInContext(
                NonNull::from(cx.llcx).as_ptr(),
                NonNull::from(llfunc).as_ptr(),
                UNNAMED,
            );
            let llbuilder = LLVMCreateBuilderInContext(NonNull::from(cx.llcx).as_ptr());
            LLVMPositionBuilderAtEnd(llbuilder, entry);

            // get params
            let inst = LLVMGetParam(NonNull::from(llfunc).as_ptr(), 0);
            let idx = LLVMGetParam(NonNull::from(llfunc).as_ptr(), 1);

            inst_data.store_is_collapsible(cx, &*llbuilder, &*inst, &*idx);

            LLVMBuildRetVoid(llbuilder);
            LLVMDisposeBuilder(llbuilder);
        }

        (llfunc, fn_type)
    }

    fn invalid_param_err(
        cx: &CodegenCx<'_, 'll>,
    ) -> (&'ll llvm_sys::LLVMType, &'ll llvm_sys::LLVMValue) {
        let val = cx
            .get_func_by_name("push_invalid_param_err")
            .expect("stdlib function push_invalid_param_err is missing");

        let ty = cx.ty_func(&[cx.ty_ptr(), cx.ty_ptr(), cx.ty_ptr(), cx.ty_int()], cx.ty_void());

        (ty, val)
    }

    fn invalid_hidden_param_err(
        cx: &CodegenCx<'_, 'll>,
    ) -> (&'ll llvm_sys::LLVMType, &'ll llvm_sys::LLVMValue) {
        let val = cx
            .get_func_by_name("invalid_hidden_param_err")
            .expect("stdlib function invalid_hidden_param_err is missing");

        let ty = cx.ty_func(&[cx.ty_ptr(), cx.ty_ptr(), cx.ty_ptr()], cx.ty_void());

        (ty, val)
    }

    pub fn setup_model_prototype(&self) -> &'ll llvm_sys::LLVMValue {
        let cx = &self.cx;
        let name = &format!("setup_model_{}", &self.module.sym);

        let fun_ty = cx.ty_func(&[cx.ty_ptr(); 4], cx.ty_void());
        cx.declare_ext_fn(name, fun_ty)
    }

    pub fn setup_model(&self) -> &'ll llvm_sys::LLVMValue {
        let llfunc = self.setup_model_prototype();
        let OsdiCompilationUnit { inst_data, model_data, tys, cx, .. } = self;

        let func = &self.module.model_param_setup;
        let intern = &self.module.model_param_intern;

        let mut cfg = ControlFlowGraph::new();
        cfg.compute(func);
        let mut builder = Builder::new(cx, func, llfunc, Some(cx.ty_int()), true);
        let postorder: Vec<_> = cfg.postorder(func).collect();

        let handle = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 0) };
        let model = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 1) };
        let simparam = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 2) };

        builder.params = vec![BuilderVal::Undef; intern.params.len()].into();
        self.bind_oomr_exports(intern, unsafe { &*model }, &mut builder);

        for (i, param) in model_data.params.keys().copied().enumerate() {
            let i = i as u32;

            let dst = intern.params.unwrap_index(&ParamKind::Param(param));
            let loc = unsafe { model_data.nth_param_loc(cx, i, &*model) };
            builder.params[dst] = BuilderVal::Load(Box::new(loc));

            let dst = intern.params.unwrap_index(&ParamKind::ParamGiven { param });
            // A `localparam` is never externally overridable (Verilog-AMS LRM):
            // force its "given" flag to a constant false so the parameter-init
            // code always stores the declared default expression, unconditionally
            // overwriting any value the simulator wrote into the parameter slot.
            let is_given = if param.is_local(self.db) {
                cx.const_bool(false)
            } else {
                unsafe { model_data.is_nth_param_given(cx, i, &*model, builder.llbuilder) }
            };
            builder.params[dst] = BuilderVal::Eager(is_given);
        }

        let mut builtin_blocks: HashMap<OsdiInstanceParam, LLVMBasicBlockRef> = HashMap::new();
        let mut builtin_values: HashMap<OsdiInstanceParam, &LLVMValue> = HashMap::new();

        for (i, param) in inst_data.params.keys().enumerate() {
            let i = i as u32;

            let is_given =
                unsafe { model_data.is_nth_inst_param_given(cx, i, &*model, builder.llbuilder) };

            let val =
                unsafe { model_data.read_nth_inst_param(inst_data, i, &*model, builder.llbuilder) };

            match *param {
                OsdiInstanceParam::Builtin(builtin) => {
                    let default_val = builtin.default_value();
                    let default_val = cx.const_real(default_val);
                    let val = unsafe { builder.select(is_given, val, default_val) };
                    unsafe {
                        let bb = LLVMGetInsertBlock(builder.llbuilder);
                        builtin_blocks.insert(*param, bb);
                    }
                    builtin_values.insert(*param, val);
                    // Never true! But does not matter because we never use these LLVM values in built code.
                    if let Some(dst) = intern.params.index(&ParamKind::ParamSysFun(builtin)) {
                        builder.params[dst] = BuilderVal::Eager(val);
                    }
                }
                OsdiInstanceParam::User(param) => {
                    // Debug: Processing OsdiInstanceParam::User
                    let dst = intern.params.unwrap_index(&ParamKind::Param(param));
                    // Debug: Destination index for user param: dst
                    builder.params[dst] = BuilderVal::Eager(val);
                    let dst = intern.params.unwrap_index(&ParamKind::ParamGiven { param });
                    // localparams are never externally overridable (see above)
                    let is_given =
                        if param.is_local(self.db) { cx.const_bool(false) } else { is_given };
                    builder.params[dst] = BuilderVal::Eager(is_given);
                }
            }
        }

        let res = unsafe { &*llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 3) };

        let err_cap = unsafe { builder.alloca(cx.ty_int()) };

        let flags = unsafe { builder.struct_gep(tys.osdi_init_info, res, 0) };
        let err_len = unsafe { builder.struct_gep(tys.osdi_init_info, res, 1) };
        let err_ptr = unsafe { builder.struct_gep(tys.osdi_init_info, res, 2) };

        builder.ret_store_ptr.set(Some(flags));

        let nullptr = cx.const_null_ptr();
        let zero = cx.const_unsigned_int(0);

        unsafe {
            builder.store(err_ptr, nullptr);
            builder.store(err_len, zero);
            builder.store(err_cap, zero);
            builder.store(flags, zero);
        }

        let invalid_param_err = Self::invalid_param_err(cx);
        let invalid_hidden_param_err = Self::invalid_hidden_param_err(cx);
        // Debug: invalid_param_err retrieved

        let ret_flags = builder.ret_allocated.unwrap();
        unsafe { builder.store(ret_flags, cx.const_int(0)) };

        builder.callbacks =
            general_callbacks(intern, &mut builder, ret_flags, unsafe { &*handle }, unsafe {
                &*simparam
            });
        for (call_id, call) in intern.callbacks.iter_enumerated() {
            if let CallBackKind::ReadParameter(param) = call {
                builder.callbacks[call_id] =
                    Some(self.parameter_reader(*param, unsafe { &*model }, &mut builder));
            }
            if let CallBackKind::Random(kind) = call {
                builder.callbacks[call_id] = Some(crate::random::setup_callback(
                    &builder,
                    *kind,
                    unsafe { &*handle },
                    ret_flags,
                ));
            }
            if let CallBackKind::ParamInfo(ParamInfoKind::Invalid, param) = call {
                if self.module.oomr_exports.contains(param)
                    || self.module.info.hidden_params().iter().any(|hidden| hidden.param == *param)
                {
                    let message = hidden_param_bounds_message(
                        &self.module.info.name(self.db),
                        &param.name(self.db),
                    );
                    let cb = CallbackFun::Prebuilt(BuiltCallbackFun {
                        fun_ty: invalid_hidden_param_err.0,
                        fun: invalid_hidden_param_err.1,
                        state: vec![
                            unsafe { &*handle },
                            ret_flags,
                            cx.const_str_uninterned(&message),
                        ]
                        .into_boxed_slice(),
                        num_state: 0,
                    });
                    builder.callbacks[call_id] = Some(cb);
                } else if !self.module.info.params()[param].is_instance {
                    let id =
                        model_data.params.get_index_of(param).unwrap() + inst_data.params.len();
                    let err_param = cx.const_unsigned_int(id as u32);
                    let cb = CallbackFun::Prebuilt(BuiltCallbackFun {
                        fun_ty: invalid_param_err.0,
                        fun: invalid_param_err.1,
                        state: vec![err_ptr, err_len, err_cap, err_param].into_boxed_slice(),
                        num_state: 0,
                    });

                    builder.callbacks[call_id] = Some(cb);
                }
            }
        }

        unsafe {
            builder.build_consts();
            builder.build_func();
        }

        let exit_bb = *postorder
            .iter()
            .find(|bb| {
                func.layout
                    .last_inst(**bb)
                    .map_or(true, |term| !func.dfg.insts[term].is_terminator())
            })
            .unwrap();

        // Save samples in their draw blocks, so skipped defaults leave their slots untouched.
        for (&output, value) in &intern.outputs {
            let PlaceKind::GlobalRandomSample { param, expr } = output else { continue };
            let value = value.unwrap_unchecked();
            let inst = func.dfg.value_def(value).unwrap_inst();
            let Some(bb) = func.layout.inst_block(inst) else { continue };
            builder.select_bb_before_terminator(bb);
            let slot = model_data.global_sample_loc(cx, param, expr, unsafe { &*model });
            unsafe {
                let value = builder.values[value].get(&builder);
                let slot = &*slot.to_ptr(builder.llbuilder);
                builder.store(slot, value);
            }
        }

        // store model parameters to reflect defaulted values
        for (i, param) in model_data.params.keys().enumerate() {
            let val = intern.outputs[&PlaceKind::Param(*param)].unwrap_unchecked();
            let inst = func.dfg.value_def(val).unwrap_inst();
            let bb = func.layout.inst_block(inst).unwrap();
            builder.select_bb_before_terminator(bb);
            unsafe {
                let val = builder.values[val].get(&builder);
                model_data.store_nth_param(i as u32, &*model, val, builder.llbuilder);
            }
        }

        // store instance parameters to reflect defaulted values
        for (i, param) in inst_data.params.keys().enumerate() {
            match param {
                OsdiInstanceParam::Builtin(_) => {
                    if let Some(bb) = builtin_blocks.get(param) {
                        let val = builtin_values.get(param).unwrap();
                        unsafe {
                            let bb_ptr = NonNull::from(&**bb).as_ptr();
                            let inst = LLVMGetLastInstruction(bb_ptr);
                            LLVMPositionBuilder(
                                builder.llbuilder as *const _ as *mut _,
                                bb_ptr,
                                inst,
                            );
                            model_data.store_nth_inst_param(
                                inst_data,
                                i as u32,
                                &*model,
                                val,
                                builder.llbuilder,
                            );
                        }
                    }
                }
                OsdiInstanceParam::User(param) => {
                    let val = intern.outputs[&PlaceKind::Param(*param)].unwrap_unchecked();
                    let inst = func.dfg.value_def(val).unwrap_inst();
                    let bb = func.layout.inst_block(inst).unwrap();
                    builder.select_bb_before_terminator(bb);
                    unsafe {
                        let val = builder.values[val].get(&builder);
                        model_data.store_nth_inst_param(
                            inst_data,
                            i as u32,
                            &*model,
                            val,
                            builder.llbuilder,
                        );
                    }
                }
            }
        }

        // Exported localparams follow the ordinary initializer control flow.
        // Their definitions may not dominate the error exits.
        for &param in &self.module.oomr_exports {
            let val = intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked();
            let inst = func.dfg.value_def(val).unwrap_inst();
            builder.select_bb_before_terminator(func.layout.inst_block(inst).unwrap());
            unsafe {
                let loc = model_data.hidden_param_loc(inst_data, cx, param, &*model).unwrap();
                let ptr = &*loc.to_ptr(builder.llbuilder);
                builder.store(ptr, builder.values[val].get(&builder));
            }
        }
        // store runtime hidden parameters after all initializers.
        builder.select_bb(exit_bb);
        for &param in model_data.hidden_params.keys() {
            if self.module.oomr_exports.contains(&param) {
                continue;
            }
            let val = intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked();
            unsafe {
                let val = builder.values[val].get(&builder);
                let loc = model_data.hidden_param_loc(inst_data, cx, param, &*model).unwrap();
                let ptr = &*loc.to_ptr(NonNull::from(&*builder.llbuilder).as_ptr());
                builder.store(ptr, val);
            }
        }

        if !self.module.oomr_exports.is_empty() {
            unsafe {
                let ready = model_data.exports_ready(cx, &*model);
                let ptr = &*ready.to_ptr(builder.llbuilder);
                builder.store(ptr, cx.const_bool(true));
            }
        }
        unsafe { builder.ret_void() }

        llfunc
    }

    pub fn setup_instance_prototype(&self) -> &'ll llvm_sys::LLVMValue {
        let cx = self.cx;
        let name = format!("setup_instance_{}", self.module.sym);
        let ptr = cx.ty_ptr();
        let args = [ptr, ptr, ptr, cx.ty_double(), cx.ty_int(), ptr, ptr];
        cx.declare_ext_fn(&name, cx.ty_func(&args, cx.ty_void()))
    }

    pub fn setup_instance(&mut self) -> &'ll llvm_sys::LLVMValue {
        // Debug: Entering setup_instance
        let mark_collapsed = self.mark_collapsed();
        // Debug: mark_collapsed output: (llfunc, fn_type)
        let llfunc = self.setup_instance_prototype();
        // Debug: setup_instance_prototype output: llfunc
        let OsdiCompilationUnit { inst_data, model_data, tys, cx, module, .. } = &*self;

        let func = &module.init.func;
        let intern = &module.init.intern;
        let mut builder = Builder::new(cx, func, llfunc, Some(cx.ty_int()), true);

        let handle = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 0) };
        let instance = unsafe { &*llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 1) };
        let model = unsafe { &*llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 2) };
        let temperature =
            unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 3) };
        let connected_terminals =
            unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 4) };
        let simparam = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 5) };
        let res = unsafe { llvm_sys::core::LLVMGetParam(NonNull::from(llfunc).as_ptr(), 6) };
        // Debug: Parameters retrieved

        let ret_flags = builder.ret_allocated.unwrap();
        unsafe { builder.store(ret_flags, cx.const_int(0)) };
        // Debug: ret_flags initialized

        // Hidden state is initialized only if INIT_HIDDEN_STATE is set in res->flags.
        // Must be read before res->flags is cleared.
        let init_hidden = unsafe {
            let flags = builder.struct_gep(tys.osdi_init_info, &*res, 0);
            let flags = builder.load(cx.ty_int(), flags);
            is_flag_set(cx, INIT_HIDDEN_STATE, flags, builder.llbuilder)
        };

        // Default initialization of the hidden state
        for &key in inst_data.hidden_state.keys() {
            let (ptr, ty) = inst_data.hidden_state_ptr(builder.llbuilder, key, false, instance);
            unsafe {
                let old = builder.load(ty, ptr);
                let init = match key.init_value() {
                    Some(val) => cx.const_real(val),
                    None => &*LLVMConstNull(NonNull::from(ty).as_ptr()),
                };
                let val = builder.select(init_hidden, init, old);
                builder.store(ptr, val)
            };
        }

        // Fill constants section of instance data
        unsafe { inst_data.store_consts(cx, instance, builder.llbuilder) };

        builder.params = vec![BuilderVal::Undef; intern.params.len()].into();
        self.bind_oomr_exports(intern, model, &mut builder);

        let true_ = cx.const_bool(true);
        // Debug: true_ constant created

        for (i, param) in inst_data.params.keys().enumerate() {
            let i = i as u32;

            // Debug: Processing inst_data.params
            let is_inst_given =
                unsafe { inst_data.is_nth_param_given(cx, i, instance, builder.llbuilder) };
            // Debug: is_inst_given for param {}: is_inst_given
            let is_given = unsafe {
                let is_given_model =
                    model_data.is_nth_inst_param_given(cx, i, model, builder.llbuilder);
                builder.select(is_inst_given, true_, is_given_model)
            };
            // Debug: is_given for param {}: is_given

            let inst_val = unsafe { inst_data.read_nth_param(i, instance, builder.llbuilder) };
            // Debug: inst_val for param {}: inst_val
            let model_val =
                unsafe { model_data.read_nth_inst_param(inst_data, i, model, builder.llbuilder) };
            // Debug: model_val for param {}: model_val
            let val = unsafe { builder.select(is_inst_given, inst_val, model_val) };
            // Debug: Selected val for param {}: val

            match *param {
                OsdiInstanceParam::Builtin(builtin) => {
                    let default_val = builtin.default_value();
                    let default_val = cx.const_real(default_val);
                    // Debug: Processing OsdiInstanceParam::Builtin
                    let val = unsafe { builder.select(is_given, val, default_val) };
                    // Debug: Selected val for builtin param: val
                    unsafe {
                        inst_data.store_nth_param(i, instance, val, builder.llbuilder);
                    }
                    if let Some(dst) = intern.params.index(&ParamKind::ParamSysFun(builtin)) {
                        builder.params[dst] = BuilderVal::Eager(val);
                    }
                }
                OsdiInstanceParam::User(param) => {
                    let dst = intern.params.unwrap_index(&ParamKind::Param(param));
                    builder.params[dst] = BuilderVal::Eager(val);
                    // Store in instance structure to reflect defaulted value
                    unsafe {
                        inst_data.store_nth_param(i, instance, val, builder.llbuilder);
                    }
                    let dst = intern.params.unwrap_index(&ParamKind::ParamGiven { param });
                    // localparams are never externally overridable
                    let is_given =
                        if param.is_local(self.db) { cx.const_bool(false) } else { is_given };
                    builder.params[dst] = BuilderVal::Eager(is_given);
                }
            }
        }

        for (i, param) in model_data.params.keys().copied().enumerate() {
            let i = i as u32;

            if let Some(dst) = intern.params.index(&ParamKind::Param(param)) {
                let loc = model_data.nth_param_loc(cx, i, model);
                builder.params[dst] = BuilderVal::Load(Box::new(loc));
            }

            if let Some(dst) = intern.params.index(&ParamKind::ParamGiven { param }) {
                // localparams are never externally overridable
                let is_given = if param.is_local(self.db) {
                    cx.const_bool(false)
                } else {
                    unsafe { model_data.is_nth_param_given(cx, i, model, builder.llbuilder) }
                };
                builder.params[dst] = BuilderVal::Eager(is_given);
            }
        }

        for hidden in module.info.hidden_params().iter().filter(|hidden| !hidden.is_instance) {
            let param = hidden.param;
            if let Some(dst) = intern.params.index(&ParamKind::Param(param)) {
                builder.params[dst] =
                    if let Some(constant) = module.hidden_param_constants.get(&param) {
                        cx.const_val(constant).into()
                    } else {
                        model_data.hidden_param_loc(inst_data, cx, param, model).unwrap().into()
                    };
            }
        }

        for (dst, (kind, &value)) in intern.params.iter_enumerated() {
            if let ParamKind::GlobalRandomSample { param, expr } = *kind {
                if func.dfg.value_dead(value) {
                    continue;
                }
                builder.params[dst] = model_data.global_sample_loc(cx, param, expr, model).into();
            }
        }

        if let Some(dst) = intern.params.index(&ParamKind::Temperature) {
            builder.params[dst] = BuilderVal::Eager(unsafe { &*temperature })
        }

        for (node_id, unknown) in module.dae_system.unknowns.iter_enumerated() {
            if let SimUnknownKind::KirchoffLaw(node) = unknown {
                if let Some((dst, val)) =
                    intern.params.index_and_val(&ParamKind::PortConnected { port: *node })
                {
                    if func.dfg.value_dead(*val) {
                        continue;
                    }

                    let id = cx.const_unsigned_int(node_id.into());
                    let is_connected =
                        unsafe { builder.int_cmp(id, &*connected_terminals, LLVMIntSLT) };
                    builder.params[dst] = BuilderVal::Eager(is_connected)
                }
            }
        }

        // store for use in eval() function
        unsafe { inst_data.store_temperature(&mut builder, instance, &*temperature) };
        unsafe { inst_data.store_connected_ports(&mut builder, instance, &*connected_terminals) };

        // Debug: Setting up trivial callbacks
        let trivial_cb = cx.trivial_callbacks(&[]);
        // Debug: trivial_cb initialized

        let err_cap = unsafe { builder.alloca(cx.ty_int()) };

        let flags = unsafe { builder.struct_gep(tys.osdi_init_info, &*res, 0) };
        let err_len = unsafe { builder.struct_gep(tys.osdi_init_info, &*res, 1) };
        let err_ptr = unsafe { builder.struct_gep(tys.osdi_init_info, &*res, 2) };

        let nullptr = cx.const_null_ptr();
        let zero = cx.const_unsigned_int(0);

        builder.ret_store_ptr.set(Some(flags));

        unsafe {
            builder.store(err_ptr, nullptr);
            builder.store(err_len, zero);
            builder.store(err_cap, zero);
            builder.store(flags, zero);
        }

        let invalid_param_err = Self::invalid_param_err(cx);
        let invalid_hidden_param_err = Self::invalid_hidden_param_err(cx);
        builder.callbacks =
            general_callbacks(intern, &mut builder, ret_flags, unsafe { &*handle }, unsafe {
                &*simparam
            });
        for (call_id, call) in intern.callbacks.iter_enumerated() {
            let cb = match call {
                CallBackKind::ReadParameter(param) => {
                    self.parameter_reader(*param, model, &mut builder)
                }
                CallBackKind::Random(kind) => {
                    crate::random::setup_callback(&builder, *kind, unsafe { &*handle }, ret_flags)
                }
                CallBackKind::ParamInfo(ParamInfoKind::Invalid, param) => {
                    if module.oomr_exports.contains(param)
                        || module.info.hidden_params().iter().any(|hidden| hidden.param == *param)
                    {
                        let message = hidden_param_bounds_message(
                            &module.info.name(self.db),
                            &param.name(self.db),
                        );
                        CallbackFun::Prebuilt(BuiltCallbackFun {
                            fun_ty: invalid_hidden_param_err.0,
                            fun: invalid_hidden_param_err.1,
                            state: vec![
                                unsafe { &*handle },
                                ret_flags,
                                cx.const_str_uninterned(&message),
                            ]
                            .into_boxed_slice(),
                            num_state: 0,
                        })
                    } else if let Some(id) = inst_data
                        .params
                        .get_index_of(&OsdiInstanceParam::User(*param))
                        .or_else(|| {
                            // Instance-time bounds failures use the model parameter's public ID.
                            model_data
                                .params
                                .get_index_of(param)
                                .map(|id| id + inst_data.params.len())
                        })
                    {
                        let err_param = cx.const_unsigned_int(id as u32);
                        CallbackFun::Prebuilt(BuiltCallbackFun {
                            fun_ty: invalid_param_err.0,
                            fun: invalid_param_err.1,
                            state: vec![err_ptr, err_len, err_cap, err_param].into_boxed_slice(),
                            num_state: 0,
                        })
                    } else {
                        CallbackFun::Prebuilt(trivial_cb.clone())
                    }
                }
                CallBackKind::CollapseHint(node1, node2) => {
                    let node1 = module
                        .dae_system
                        .unknowns
                        .unwrap_index(&SimUnknownKind::KirchoffLaw(*node1));
                    let node2 = node2.map(|node2| {
                        module.dae_system.unknowns.unwrap_index(&SimUnknownKind::KirchoffLaw(node2))
                    });
                    let mut state = vec![];
                    module.node_collapse.hint(node1, node2, |pair| {
                        state.push(instance);
                        state.push(cx.const_unsigned_int(pair.into()));
                    });
                    CallbackFun::Prebuilt(BuiltCallbackFun {
                        fun_ty: mark_collapsed.1,
                        fun: mark_collapsed.0,
                        state: state.into_boxed_slice(),
                        num_state: 2,
                    })
                }
                _ => continue,
            };

            builder.callbacks[call_id] = Some(cb);
        }

        unsafe {
            // This fills builder.values with builder.params based on
            // param keys associated with a MIR values.
            // Also builds constants from MIR
            builder.build_consts();
            builder.build_func();
        }
        // Debug: Building function
        let exit_bb = func.layout.last_block().unwrap();
        // Debug: exit_bb determined

        // store parameters
        for (i, param) in inst_data.params.keys().enumerate() {
            let val = match param {
                OsdiInstanceParam::Builtin(_) => continue,
                OsdiInstanceParam::User(param) => {
                    intern.outputs[&PlaceKind::Param(*param)].unwrap_unchecked()
                }
            };

            let inst = func.dfg.value_def(val).unwrap_inst();
            let bb = func.layout.inst_block(inst).unwrap();
            builder.select_bb_before_terminator(bb);

            unsafe {
                let val = builder.values[val].get(&builder);
                inst_data.store_nth_param(i as u32, instance, val, builder.llbuilder);
            }
        }

        builder.select_bb(exit_bb);
        for &param in inst_data.hidden_params.keys() {
            let val = intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked();
            unsafe {
                let val = builder.values[val].get(&builder);
                let loc = inst_data.hidden_param_loc(cx, param, instance).unwrap();
                let ptr = &*loc.to_ptr(NonNull::from(&*builder.llbuilder).as_ptr());
                builder.store(ptr, val);
            }
        }

        for (&kind, val) in module.init.intern.outputs.iter() {
            if let PlaceKind::CollapseImplicitEquation(eq) = kind {
                let should_collapse = val.unwrap_unchecked();
                let eq = module.dae_system.unknowns.unwrap_index(&SimUnknownKind::Implicit(eq));

                let llcx = cx.llcx;
                let llbuilder = &*builder.llbuilder;
                unsafe {
                    let else_bb = LLVMAppendBasicBlockInContext(
                        NonNull::from(llcx).as_ptr(),
                        NonNull::from(builder.fun).as_ptr(),
                        UNNAMED,
                    );
                    let then_bb = LLVMAppendBasicBlockInContext(
                        NonNull::from(llcx).as_ptr(),
                        NonNull::from(builder.fun).as_ptr(),
                        UNNAMED,
                    );
                    let should_collapse = builder.values[should_collapse].get(&builder);
                    LLVMBuildCondBr(
                        NonNull::from(llbuilder).as_ptr(),
                        NonNull::from(should_collapse).as_ptr(),
                        then_bb,
                        else_bb,
                    );
                    LLVMPositionBuilderAtEnd(NonNull::from(llbuilder).as_ptr(), then_bb);
                    module.node_collapse.hint(eq, None, |pair| {
                        let idx = cx.const_unsigned_int(pair.into());
                        inst_data.store_is_collapsible(cx, builder.llbuilder, instance, idx);
                    });
                    LLVMBuildBr(NonNull::from(llbuilder).as_ptr(), else_bb);
                    LLVMPositionBuilderAtEnd(NonNull::from(llbuilder).as_ptr(), else_bb);
                }
            }
        }

        unsafe { builder.ret_void() }

        for (&val, &slot) in module.init.cached_vals.iter() {
            let inst = func.dfg.value_def(val).unwrap_inst();
            let bb = func.layout.inst_block(inst).unwrap();
            builder.select_bb_before_terminator(bb);
            let inst = func.dfg.value_def(val).unwrap_inst();
            let bb = func.layout.inst_block(inst).unwrap();
            builder.select_bb_before_terminator(bb);
            unsafe {
                match builder.values[val] {
                    BuilderVal::Undef => {
                        // Unconditional $fatal() eliminates some values so that
                        // the corresponding cache entries are left undefined.
                        // Avoid panic in get() and emit a warning.
                        println!("Warning: setup MIR {} undefined in cache", val);
                        continue;
                    }
                    _ => {}
                }
                let val = builder.values[val].get(&builder);
                inst_data.store_cache_slot(module, builder.llbuilder, slot, instance, val)
            }
        }

        // Values of the hidden state variables after the analog initial blocks
        for (&kind, val) in module.init.intern.outputs.iter() {
            let PlaceKind::HiddenStateInit(var) = kind else { continue };
            let val = val.unwrap_unchecked();
            let inst = func.dfg.value_def(val).unwrap_inst();
            let bb = func.layout.inst_block(inst).unwrap();
            builder.select_bb_before_terminator(bb);
            unsafe {
                if let BuilderVal::Undef = builder.values[val] {
                    // Unconditional $fatal() in analog initial blocks
                    continue;
                }
                let val = builder.values[val].get(&builder);
                let (ptr, ty) = inst_data.hidden_state_ptr(
                    builder.llbuilder,
                    HiddenStateKey::Var(var),
                    false,
                    instance,
                );
                let old = builder.load(ty, ptr);
                let val = builder.select(init_hidden, val, old);
                builder.store(ptr, val)
            }
        }

        llfunc
    }
}

# Paramset overloading: primary-LRM research

Research date: 2026-12-07. **Temporary implementation research; not a final specification or API decision.** This artifact may be checked in for the work and dropped afterward. Product scope supplied for this research: full LRM overloading, simulator selection per instance, and OpenVAF preservation of candidates and their parameter/range/port information. Legacy-loader safeguards are explicitly deferred. This note does not prescribe an ABI, implementation strategy, or compatibility fallback.

## Authority, provenance, and citation convention

Authority: **Accellera Std VAMS-2023, Verilog-AMS Language Reference Manual, cover dated February 14, 2024**. The edition name is 2023; the cover and copyright date are 2024.

- Official PDF: <https://www.accellera.org/images/downloads/standards/v-ams/VAMS-LRM-2023.pdf>.
- Existing local primary publication inspected: `/home/amoghasiddhi/git/gnucap-workspace/.opencode/context/VAMS-LRM-2023.pdf`.
- This session successfully downloaded the official URL with `curl -L --fail` to `/tmp/opencode/paramset-official-VAMS-2023.pdf`. Both files have **identical SHA-256**: `e93b5b6a767fe10e0e4a3ef312ffdc67907ffcc3c7553d16e04e03383a99c134`.
- `pdfinfo` reports 442 physical pages. Actual text was extracted with `pdftotext -layout`, including separate extractions of physical pages 156–160, 40–45, and 175–176. Full extraction: `/tmp/opencode/paramset-overloading-VAMS-2023.txt`. Cover/date were also checked in the freshly downloaded official copy.
- `AGENTS.md`, `paramset_language_contract.md`, and `lrm-hierarchical-references.md` were read for context/provenance, **not treated as authority**. In particular, the earlier note's download challenge no longer applies to this session.

All page references below are **printed publication pages**, not physical PDF pages. For these Arabic-numbered pages, physical PDF page = printed page + 13. Citation keys identify exact locations in this edition:

| Key | Section / subject | Printed pages | Physical PDF pages |
| --- | --- | --- | --- |
| P | §3.4; Syntax 3-2; §3.4.1–3.4.2, declarations, types, value ranges | 27–29 | 40–42 |
| L | §3.4.5, local parameters | 30 | 43 |
| A | §3.4.7, aliases | 31–32 | 44–45 |
| I | §6.2.2; Syntax 6-2, instance connections | 136–138 | 149–151 |
| D | §6.3–6.3.1, override precedence and defparam restrictions | 138–139 | 151–152 |
| O | §6.3.2–6.3.3, ordered/named parameter assignment | 140–141 | 153–154 |
| DEP | §6.3.4–6.3.6, parameter dependence, override detection, system parameters | 141–142 | 154–155 |
| S | §6.4; Syntax 6-4, paramsets and chains | 143–144 | 156–157 |
| ST | §6.4.1, paramset statements | 144–145 | 157–158 |
| SEL | §6.4.2, eligibility and ranked selection | 145–147; operative rules 145–146 | 158–160 |
| OUT | §6.4.3, output variables | 147 | 160 |
| PORT | §6.5.4–6.5.7.1, ordered/named connections, compatibility, width | 150–152 | 163–165 |
| E | §6.9 introductory paragraph; §6.9.2–6.9.4 | 162–163 | 175–176 |
| B | §9.19, explicit binding detection | 251 | 264 |

## Concise normative summary

### Candidates, ownership, and timing

1. Paramset identifiers **need not be unique**. Same-named definitions may refer to different modules. During elaboration the **simulator shall choose an appropriate paramset for every instance** referencing that name. A source definition is therefore not a global winner for all uses of that name. [SEL, p.145]
2. A paramset contains no behavioral code; behavior comes from its associated module. Its header may instead name another paramset, forming a chain that **must terminate at a module**. Its override interface is not the entire underlying module interface: the §6.4 example explicitly errors when an instance tries to override underlying-module parameters absent from the paramset. [S, pp.143–144]
3. Selection for an overloaded-paramset instantiation inside a generate construct occurs **after that construct is evaluated**, because instance values and connections can change. Elaboration computes parameter values, selects paramsets, resolves hierarchy, and establishes connectivity. Discipline resolution should occur after selection; automatic connect-module insertion is post-elaboration. [E, pp.162–163]
4. A module associated with a paramset may not contain a `defparam` in or below its hierarchy. An external `defparam` is not categorically forbidden: §6.3 expressly says a conflict with a paramset-instance parameter is resolved by selecting with the `defparam` value. The general restrictions on where a `defparam` may originate/target still apply. [S, p.144; D, pp.138–139; E, p.163]

### Eligibility: four simultaneous conditions

For each candidate, §6.4.2 requires:

- Every parameter overridden on the instance must be a parameter of that paramset. [SEL, p.145]
- **All** its parameter values, using overrides **and defaults**, must satisfy the ranges declared in that paramset. Checking only explicitly overridden parameters is insufficient. [SEL, p.146]
- Its local parameters, **computed from parameters**, must satisfy their declared ranges. These are predicates on the candidate's instance-specific values, not independently overrideable inputs. [SEL, p.146; L, p.30]
- The underlying module must declare a port for every port connected in the instance line. [SEL, p.146]

Failure of an own-parameter/localparam range makes that candidate inapplicable; it is not automatically a fatal range error for the whole overload group. The LRM's own example deliberately uses an invalid *default* as a discriminator (below). [SEL, pp.145–147]

### Tie-breakers: strict priority, not a combined score

Among eligible candidates, apply these criteria **in order**, proceeding only if more than one remains:

1. **Fewest un-overridden parameters.**
2. **Greatest number of local parameters with specified ranges.**
3. **Fewest ports not connected in the instance line.**

An unresolved tie is explicitly an error. There is no source-order, first-declared, last-declared, smallest-range, closest-default, best-type-conversion, or preferred-module tie-breaker in this list. The retained set is successively narrowed; a candidate losing the first criterion cannot win through the second or third. [SEL, p.146]

**No eligible candidate:** no legal selection exists because all four eligibility rules are mandatory and the simulator must choose an appropriate candidate. Reporting failure is the necessary consequence. Distinguish that deduction from the text's explicit error sentence, which specifically covers **more than one** candidate remaining; §6.4.2 does not supply a separate zero-match error sentence or diagnostic wording. [SEL, pp.145–146]

### Underlying-module ranges are not selection predicates

If a paramset assigns a module parameter a value outside that module parameter's range, this **shall be an error**. The simulator considers only the paramset's own parameter ranges when choosing. Read the latter sentence together with the preceding explicit localparam eligibility bullet: it excludes **underlying-module** ranges, not the paramset's own ranged localparams. Do not remove a candidate because its module assignment fails, then silently select a less-preferred alternative. [SEL, p.146]

The source does not define speculative evaluation/error timing for rejected candidates. The clear selection rule is that module-range failure is **not a discriminator**; whether an invalid assignment in a never-selected definition is diagnosed eagerly is a separate question, not permission to backtrack. [SEL, p.146]

## Parameter, default, range, and declaration-order details

- Every parameter has a default. Declaration initializers use constant numbers and previously defined parameters. An untyped parameter derives its type from its final value after overrides; explicitly typed integer/real parameters undergo the specified conversions. Strings have separate type restrictions. Candidate testing therefore cannot generally be untyped comparison of raw override text. [P, pp.27–28]
- Dependent parameter defaults update when their input parameters change. For example, `parameter real w=1; parameter real area=2*w;` gives default `area=6` when `w` is overridden to 3, unless `area` itself is overridden. A localparam depending on `w` also changes, but cannot be directly changed by ordered/named assignment or `defparam`. [DEP, p.141; L, p.30]
- Numeric ranges support inclusive/exclusive endpoints, mixed endpoint inclusion, `inf`/`-inf`, and exclusion clauses including excluded individual values. The first numeric endpoint must be smaller than the second. Strings support allowed/disallowed lists. Range bounds use constant expressions, so preserve parameter dependencies in bounds rather than assuming all bounds are literal constants. [P, pp.28–29, Syntax 3-2]
- §3.4.2 checks the actual instance value, not the declaration's default in isolation. **An invalid default is not by itself a reason to reject the declaration** if a valid instance override can replace it. §6.4.2 then checks every final parameter value for each candidate instance. [P, p.29; SEL, pp.146–147]
- The LRM's mismatch paramset declares `parameter integer mm=0 from (0:1];`. An instance with `.mm(1)` may use it; an instance omitting `mm` cannot, because final `mm=0` is out of range. This is an explicit standard example, not an invented extension. [ST, p.145; SEL example, pp.146–147]
- Named assignment `.p()` retains the default and assigns nothing. Multiple value assignments to one parameter name are disallowed. Ordered assignments follow parameter declaration order, skip localparams and aliases, and cannot skip leftmost assignments. [O, p.140]
- An explicit override equal to the default is still an override; value equality is not override provenance. §9.19 specifically distinguishes those cases. Accordingly, do not count un-overridden parameters by comparing values with defaults. [B, p.251; SEL, p.146]
- Aliases are allowed in paramset declarations by Syntax 6-4. An alias inherits its original parameter's type/range; original-plus-alias or multiple-alias overrides of one parameter are errors even when values agree. Aliases should not be treated as independent parameter values. Exact overload-counting interaction is not spelled out; see open questions. [S, p.143; A, pp.31–32]
- **Declaration order has three distinct meanings:** (a) reordering same-named *candidate definitions* does not create a selection preference under §6.4.2; (b) order of *parameter declarations within a candidate* matters for dependencies and ordered overrides; (c) order of *module ports* matters for ordered connections. Do not conflate these. [SEL, p.146; P, p.27; O, p.140; PORT, p.150]
- Module-parameter assignments in a paramset may use parameters, numbers, out-of-module references to another module's **local** parameters, and the specified random functions with constant arguments. Out-of-module references to non-local parameters are disallowed. Paramset variables may be assigned nonconstant expressions but cannot supply module parameter values. These rules preclude treating every assignment RHS as a host-compilation constant. [ST, pp.144–145]

## Ports and output variables

- A paramset has its underlying module's ports, not an independently declared port list in Syntax 6-4. With named connections, match the module's external port names; named connection order is irrelevant. With ordered connections, map by the module's port order. The two connection forms cannot be mixed for one instance. [S, p.143; I, p.137; PORT, pp.150–151]
- All module ports need not be connected. A blank ordered entry means unconnected; an omitted named connection or `.port()` is also unconnected. A connection to an otherwise isolated net still counts as connected. Consequently, the third tie-breaker concerns actual connections, not simply the number of entries or names syntactically present. [I, p.137; PORT, pp.151–152; B, p.251; SEL, p.146]
- For example, with candidate modules `(p,n)` and `(p,n,b)`, `.p(a),.n(z)` leaves respectively zero and one ports unconnected; the former wins **only if the earlier tie-breakers tie**. Connecting `.b(bias)` excludes the two-port candidate. [SEL, p.146; PORT, p.151]
- Ordinary port legality still applies: named ports must be declared, widths must match, and disciplines must be compatible or handled through the specified connect mechanisms. §6.4.2 does **not** add width/discipline preference criteria; do not invent “best width/discipline match” selection. §6.9.3's ordering also cautions against making final discipline resolution a pre-selection prerequisite. [PORT, pp.151–152; SEL, p.146; E, p.163]
- Paramset output variables are a separate notion from ports or overrideable parameters. A described integer/real paramset variable is an output variable; a same-named paramset output replaces the module's reported output. A same-named undescribed paramset variable hides the module output. Leading-dot module-output reads support derived outputs. No output-variable similarity criterion appears in selection. [OUT, p.147]

## Selection decision sequence

The following is a **derived operational restatement** of the clauses, not a new elaboration algorithm:

1. Reach an actual instance in the elaborated hierarchy; evaluate any containing generate construct first. Obtain the final applicable overrides (including `defparam` precedence) and actual connection pattern. [D, p.138; E, p.163]
2. Gather the same-named candidate definitions; retain each as a distinct candidate. [SEL, p.145]
3. For each candidate, associate overrides with its declared interface; compute final typed parameter values from overrides/defaults and dependent defaults, then dependent localparams/range expressions. Reject it if any mandatory eligibility condition fails, including the underlying-module connected-port condition. This is a semantic dependency ordering, not permission to evaluate invalid expressions or random functions in an arbitrary order. [P, pp.27–29; L, p.30; DEP, p.141; SEL, pp.145–146]
4. Zero candidates: selection fails; one: select it. Otherwise successively retain the minimum un-overridden-parameter count, maximum ranged-localparam count, and minimum unconnected-port count. Stop as soon as unique. Multiple survivors after all three: error. [SEL, p.146]
5. Apply the selected paramset's allowed statements to its associated target, following a chain to the terminal module where relevant. Check module parameter ranges as errors, **not as another selection filter or retry condition**. Chains through overloaded targets need additional interpretation, as noted below. [S, pp.143–144; ST, pp.144–145; SEL, p.146]
6. Continue elaboration/connectivity/discipline handling with the selected module. Repeat selection per instance; differing overrides or generate-resolved connections can select different candidates. [SEL, p.145; E, pp.162–163]

## Compiler metadata implications — engineering deductions only

Given the stated division of responsibility (OpenVAF compiles models; simulator selects per instance), the following information must remain recoverable. These are consequences of the rules above, **not an LRM-defined compiler API**:

- Distinct candidate identity within the shared public name; associated target and terminal-module provenance. A single map entry replacing earlier same-named definitions would lose legal candidates. [S, SEL]
- Each candidate's own parameter interface, canonical alias relationships, declaration order, type/shape, defaults, dependencies, and full range predicates. Final values alone lose the distinction between defaulting and explicit overrides. [P, A, O, DEP, B, SEL]
- Localparam computations, their dependencies/ranges, and which localparams have specified ranges. Recording only their current evaluated values would lose both instance dependence and the second tie-breaker. [L, SEL]
- The underlying module's external port names, order, and signature, including width/shape and relevant discipline/direction information for ordinary connection validation. Selection also needs the instance's actual connection mask, supplied by elaboration rather than guessed by the compiler. [I, PORT, SEL, E]
- Separate paramset eligibility constraints and module assignment/range validation. Flattening them into one generic “all ranges must pass to be eligible” list would change the language. Preserve statement/dependency information needed for instance-dependent module values and derived output-variable behavior. [ST, SEL, OUT]
- Enough source/provenance information to explain no-match, each elimination, and remaining ties is useful for diagnostics, although the LRM does not mandate a metadata encoding or diagnostic format. [Engineering usability deduction from SEL]

This inventory does not settle export layout, callback signatures, serialization, eager versus deferred specialization, or legacy-loader safeguards.

## Small derived examples and research test matrix

These are language-level expectations derived from the cited clauses, **not executable tests or claims about current OpenVAF support**. Assume well-formed supporting modules, ports, and declarations; candidate counts below count actual parameters, not aliases.

Example of a computed localparam eligibility predicate:

```verilog
paramset device core;
    parameter real w = 1 from (0:inf);
    parameter real l = 1 from (0:inf);
    localparam real area = w*l from (0:10];
    .w = w;
    .l = l;
endparamset
```

`#(.w(2),.l(3))` satisfies the local predicate; `#(.w(4),.l(3))` makes this candidate inapplicable even though both override values satisfy their individual ranges. Another candidate may still match. [L, p.30; SEL, p.146]

| Case / minimal setup | Required or derived expectation | Basis |
| --- | --- | --- |
| A declares `w`; B declares `w,flavor`; instance overrides `flavor` | A inapplicable, regardless of module parameters of that name | S p.144; SEL p.145 |
| A has `mm=0 from (0:1]`; instance omits `mm`, then separately overrides `mm=1` | A inapplicable in first instance, potentially eligible in second | Standard example, ST p.145; SEL pp.146–147 |
| A has `w=1; area=2*w from (0:5]`; override `w=3`, omit `area` | Recomputed default `area=6` makes A inapplicable | DEP p.141; SEL p.146 |
| Previous case also overrides `area=4` | Its final `area` passes; do not overwrite it with the dependent default | O p.140; DEP p.141; SEL p.146 |
| Own range `from [0:1)`; values 0 and 1 | Lower endpoint passes; upper endpoint fails | P p.29 |
| Own range includes `exclude 0`; instance uses 0 | Candidate inapplicable even if an enclosing inclusion interval contains 0 | P p.29; SEL p.146 |
| String parameter restricts allowed values; override not in list | Candidate inapplicable on its own range predicate | P p.29; SEL p.146 |
| A has two parameters, both overridden; B has three, two overridden | A wins criterion 1 even if B has more ranged localparams or fewer unconnected ports | SEL p.146 |
| Equal criterion 1; A has two ranged localparams, B one | A wins criterion 2; range width is not the measure | SEL p.146 |
| Equal criteria 1–2; modules `(p,n)` versus `(p,n,b)`; only `p,n` connected | Two-port candidate wins criterion 3 | SEL p.146 |
| Same setup but `b` connected by name | Two-port candidate inapplicable | SEL p.146; PORT p.151 |
| `.b()` versus omitted `b` | Both mean unconnected for a declared `b`; not an extra actual connection | I p.137; PORT p.151 |
| Explicit override supplies the exact default value | Still count that parameter as overridden | B p.251; SEL p.146 |
| Candidates tie on all three criteria, then declarations are reordered | Error remains; neither first nor last definition wins | SEL p.146 |
| Every candidate fails eligibility | No legal selection; do not select an arbitrary fallback | Derived from mandatory SEL pp.145–146 |
| A wins; its `.r` violates core's `r` range; B would produce valid core `r` | Module-range error, not fallback to B | SEL p.146 |
| Generate iterations supply different range-selecting values | Selection after generate evaluation can differ by generated instance | E p.163 |
| External `defparam` changes the selecting parameter | Select with its overriding value, subject to hierarchy restrictions | D pp.138–139; E p.163 |
| Unique chain `outer -> inner -> core` | Legal form; must terminate at core; no justification for treating `inner` as a module | S p.143 |

## Open interpretation questions / limits of the inspected wording

These are gaps or interactions to resolve explicitly, not invitations to invent extra selection criteria:

1. **Chaining through overloads.** §6.4 permits chains; §6.4.2 selects for each instance referencing a shared name. The inspected clauses do not explicitly define an overloaded intermediate paramset's implicit instance, propagation/defaulting and override provenance between chain levels, cross-level localparam constraints, or how to count parameters/ports across those levels. A unique-target chain is clear; applying “pick the first intermediate declaration” or flattening all levels' constraints into one selector is not justified. A full implementation needs a documented interpretation or standards clarification.
2. **Aliases and implicit system parameters in counts.** Syntax 6-4 permits aliases; §6.3.6 defines implicit system parameters accessible in paramsets; §6.4.2 uses “parameters” without explicitly explaining whether/how those affect its counts. Ordinary alias override rules support canonicalizing values, but the selection wording does not explicitly settle alias-name eligibility, alias counting, or system-parameter counting. Preserve the distinction rather than assuming each spelling is another independent parameter.
3. **Empty named parameter assignments.** §6.3.3 explicitly says `.p()` assigns nothing and retains the default. Treating it as an override merely because its name appears conflicts with that wording. However, §6.4.2 does not separately specify whether mentioning an absent parameter with an empty assignment is itself an eligibility rejection. Keep assignment provenance and interface validation distinct; do not claim an explicit overload-specific rule that is absent.
4. **Explicitly empty unknown ports and excess ordered blanks.** §6.2.2 makes blanks/`.p()` unconnected; §6.5.5 still requires a named port to be a declared port. §6.4.2's eligibility bullet speaks only of ports *connected*. The treatment of an explicitly named but unknown empty port during overload filtering versus later validation is not separately specified. The same issue affects excess positional blanks. Actual nonempty connections beyond a candidate's ports clearly fail the eligibility condition.
5. **Port counting granularity.** The selection text says “ports,” not “connected scalar bits.” For ordinary scalar interfaces this is clear; vector/concatenated/partially connected port cases need a precise interpretation consistent with the external port declarations and §9.19. Do not silently replace port count with bit count.
6. **Width/discipline mismatch and selection.** Ordinary matching-width and discipline rules remain mandatory. The selection list names port existence, not type/width preference or fallback for a module failing later connection checks. Whether a mismatch should eliminate a candidate before ranking is not expressly stated in §6.4.2; no additional ranking criterion is authorized. Discipline resolution is expressly ordered after selection in §6.9.3.
7. **Evaluation side effects and unused invalid assignments.** Statistical functions are allowed in module-parameter assignment RHSs, but §6.4.2 does not prescribe speculative evaluation order/random draws for discarded candidates, nor full eager-diagnostic policy for invalid module values in unused candidates. Do not infer random-stream consumption or retry behavior from a convenient implementation.
8. **Range details beyond the inspected text.** Multiple inclusions/exclusions are allowed, but §3.4.2 does not spell out a complete set-algebra algorithm in the inspected prose, nor fully specify array-element selection predicates or NaN/nonfinite comparison policy. Such details require further primary-source investigation if needed; the scalar/ordinary string examples above do not resolve them.

## Verification outcome

The central eligibility bullets, ordered tie-breakers, unresolved-tie error, and exclusion of module ranges were checked against actual §6.4.2 text on printed pp.145–146, not copied from older notes. The default-out-of-range example was checked through its continuation on p.147. Chains, statements, and output variables were checked on pp.143–147; generate timing and elaboration ordering on pp.162–163; dependent defaults, localparam restrictions, parameter/port order, empty assignments/connections, and override provenance against the supporting clauses cited above. The official and pre-existing local PDF bytes match exactly. No compiler/runtime verification was performed or implied.

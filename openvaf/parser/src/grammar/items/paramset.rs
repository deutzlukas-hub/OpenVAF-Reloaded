use super::*;
use crate::grammar::expressions::EXPR_EXPECTED;

const PARAMSET_RECOVERY_SET: TokenSet = ITEM_RECOVERY_SET.union(TokenSet::unique(ENDPARAMSET_KW));

pub(crate) fn paramset(p: &mut Parser, m: Marker) {
    p.bump(PARAMSET_KW);
    name_r(p, TokenSet::new(&[IDENT, T![;], PARAMETER_KW, ALIASPARAM_KW, ENDPARAMSET_KW]));
    name_ref_r(p, TokenSet::new(&[T![;], PARAMETER_KW, ALIASPARAM_KW, ENDPARAMSET_KW]));
    p.expect(T![;]);
    paramset_items(p);
    p.expect(ENDPARAMSET_KW);
    m.complete(p, PARAMSET_DECL);
}

fn paramset_items(p: &mut Parser) {
    let item_recovery = PARAMSET_RECOVERY_SET.union(TokenSet::new(&[
        PARAMETER_KW,
        LOCALPARAM_KW,
        ALIASPARAM_KW,
        T![.],
    ]));
    while !p.at_ts(PARAMSET_RECOVERY_SET) {
        let m = p.start();
        let has_attrs = p.at(T!["(*"]);
        attrs(p, item_recovery);

        match p.current() {
            PARAMETER_KW | LOCALPARAM_KW => {
                parameter_decl(p, m, item_recovery);
            }
            ALIASPARAM_KW => module::alias_parameter_decl(p, m),
            T![.] if has_attrs => {
                // VAMS-2023 Syntax 6-4 forbids attributes before dot assignments.
                p.error(p.unexpected_tokens_msg(vec![PARAMETER_KW, LOCALPARAM_KW, ALIASPARAM_KW]));
                m.complete(p, ERROR);
            }
            T![.] => {
                paramset_assign(p, m, item_recovery);
            }
            _ => {
                m.abandon(p);
                // Other body syntax is deferred; retain its tokens inside the paramset node.
                p.bump_any();
            }
        }
    }
}

fn paramset_assign(p: &mut Parser, m: Marker, recovery: TokenSet) {
    p.bump(T![.]);
    if p.at(SYSFUN) {
        let name = p.start();
        p.bump(SYSFUN);
        name.complete(p, NAME_REF);
    } else {
        name_ref_r(p, recovery.union(TokenSet::new(&[T![=], T![;]])));
    }
    p.expect(T![=]);
    if p.at_ts(recovery) {
        p.error(p.unexpected_tokens_msg(EXPR_EXPECTED.to_vec()));
    } else {
        expr(p);
    }
    p.expect(T![;]);
    m.complete(p, PARAMSET_ASSIGN);
}

use super::*;
use crate::grammar::expressions::EXPR_EXPECTED;

const PARAMSET_RECOVERY_SET: TokenSet = ITEM_RECOVERY_SET.union(TokenSet::unique(ENDPARAMSET_KW));

pub(crate) fn paramset(p: &mut Parser, m: Marker) {
    p.bump(PARAMSET_KW);
    name_r(p, TokenSet::new(&[IDENT, T![;], PARAMETER_KW, ENDPARAMSET_KW]));
    name_ref_r(p, TokenSet::new(&[T![;], PARAMETER_KW, ENDPARAMSET_KW]));
    p.expect(T![;]);
    paramset_items(p);
    p.expect(ENDPARAMSET_KW);
    m.complete(p, PARAMSET_DECL);
}

fn paramset_items(p: &mut Parser) {
    let item_recovery =
        PARAMSET_RECOVERY_SET.union(TokenSet::new(&[PARAMETER_KW, LOCALPARAM_KW, T![.]]));
    while !p.at_ts(PARAMSET_RECOVERY_SET) {
        let m = p.start();

        match p.current() {
            PARAMETER_KW | LOCALPARAM_KW => {
                parameter_decl(p, m, item_recovery);
            }
            T![.] => {
                p.bump(T![.]);
                name_ref_r(p, item_recovery.union(TokenSet::new(&[T![=], T![;]])));
                p.expect(T![=]);
                if p.at_ts(item_recovery) {
                    p.error(p.unexpected_tokens_msg(EXPR_EXPECTED.to_vec()));
                } else {
                    expr(p);
                }
                p.expect(T![;]);
                m.complete(p, PARAMSET_ASSIGN);
            }
            _ => {
                m.abandon(p);
                // Other body syntax is deferred; retain its tokens inside the paramset node.
                p.bump_any();
            }
        }
    }
}

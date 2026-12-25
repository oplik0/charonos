//! The vCard rules must give the same bytes as the stock badge.

use badge_proto::vcard::{Contact, Error, Field, to_stored};
use std::ffi::CString;
use stock_oracle::{vcard_prepare, vcard_rewrite};

const HOPPER: &str = "BEGIN:VCARD\r\n\
    VERSION:4.0\r\n\
    N:Hopper;Grace;Brewster;Rear Adm.;\r\n\
    FN:Grace Hopper\r\n\
    ORG:Navy\\, Dept\\; of\r\n\
    ADR;TYPE=work:;;1 Navy Way;Arlington;;;USA\r\n\
    TEL:+1 555\r\n\
    item2.TEL;TYPE=\"voice,cell\":+1 556\r\n\
    TEL;TYPE=home,x:+1 557\r\n\
    EMAIL;TYPE=work:grace@example.org\r\n\
    EMAIL:second@example.org\r\n\
    IMPP:Signal:+49 2\r\n\
    IMPP;PREF=1:matrix:@grace:example.org\r\n\
    X-SOCIALPROFILE;TYPE=\"a;b:c\":https://example.org/@g,h\r\n\
    BDAY:19061209\r\n\
    NOTE:line one\\nline two, żółć żółć żółć żółć żółć żółć żół\r\n ć folded\r\n\
    END:VCARD\r\n";

fn same(card: &[u8], context: &str) {
    // With two defects either may be reported, so errors are not compared here.
    let ours = to_stored(card).map(String::into_bytes).ok();
    assert_eq!(ours, vcard_prepare(card).ok(), "{context}: {:?}", String::from_utf8_lossy(card));
    let Some(stored) = ours else { return };
    let text = String::from_utf8(stored).unwrap();
    let contact = Contact::parse(&text);
    // The stock editor cuts values to its fixed buffers, ours keeps them. It
    // also writes END twice if the card ends in a CR without LF.
    if text.ends_with('\r')
        || contact.family_name.len() > 47
        || contact.given_name.len() > 47
        || Field::ALL.into_iter().any(|f| contact[f].len() > stock_capacity(f))
    {
        return;
    }
    let (edited, fresh) = vcard_rewrite(&CString::new(text.clone()).unwrap());
    // Stock folds between bytes and can split a character, so only the
    // unfolded text is comparable. Ours must stay valid.
    for (ours, stock, what) in [(contact.edit(&text), edited, "edit"), (contact.to_card(), fresh, "new card")]
    {
        assert_eq!(ours.replace("\r\n ", ""), unfold(&stock), "{context}: {what} of {text:?}");
        assert!(ours.split("\r\n").all(|line| line.len() <= 75), "{context}: {ours:?}");
    }
}

/// Longest value of `vcard_data_t`.
fn stock_capacity(field: Field) -> usize {
    match field {
        Field::DisplayName | Field::Email | Field::Matrix => 95,
        Field::Organization | Field::Title | Field::Telegram | Field::Signal => 63,
        Field::Mobile | Field::HomePhone | Field::WorkPhone | Field::Threema => 31,
        Field::Url | Field::Social | Field::Note => 127,
    }
}

fn unfold(card: &[u8]) -> String {
    let mut out = card.to_vec();
    while let Some(at) = out.windows(3).position(|w| w == b"\r\n ") {
        out.drain(at..at + 3);
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn cards_match_stock() {
    let cards: &[&str] = &[
        HOPPER,
        "",
        "begin:vcard\nversion:4.0\nFN:Lower\nend:vcard",
        "BEGIN:VCARD\nVERSION:4.0\nFN:\nN:;;;;\nNOTE: \nIMPP:signal:\nTEL;TYPE=cell:\nURL:\nEND:VCARD\n\r\n\n",
        "BEGIN:VCARD\nVERSION:4.0\nN:Chef\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nN:Chef;Dein\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nN:Chef;Dein;\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nN:Ch\\;ef;De\\\\;in;x\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nno property\n:x\n.TEL;TYPE=cell:1\nEND:VCARD\n",
        "x\nBEGIN:VCARD\nVERSION:4.0\nFN:A\nEND:VCARD\n",
        "BEGIN:VCARD\nFN:A\nVERSION:4.0\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:3.0\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nFN:A\n",
        "BEGIN:VCARD\nVERSION:4.0\nBEGIN:VCARD\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nFN:A\nEND:VCARD\ntrailing\n",
        "BEGIN:VCARD\nVERSION:4.0\nFN:\u{1b}[2J\nEND:VCARD\n",
        "BEGIN:VCARD\nVERSION:4.0\nFN:C1 \u{9b}\nEND:VCARD\n",
    ];
    for card in cards {
        same(card.as_bytes(), "case");
        let ours = to_stored(card.as_bytes()).err().map(|e| e.to_string());
        assert_eq!(ours, vcard_prepare(card.as_bytes()).err(), "{card:?}");
    }
    same(b"BEGIN:VCARD\nVERSION:4.0\nFN:bad \xFF\nEND:VCARD\n", "invalid UTF-8");
    for len in [768, 769] {
        let mut card = HOPPER.replace("END:VCARD\r\n", "X-PAD:");
        card.push_str(&"p".repeat(len - card.len() - 13));
        card.push_str("\r\nEND:VCARD\r\n");
        assert_eq!(card.len(), len);
        same(card.as_bytes(), "size limit");
    }
}

/// Cuts, doubles and swaps bytes of real cards.
#[test]
fn damaged_cards_match_stock() {
    let mut state = 1u64;
    let mut below = |n: usize| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % n
    };
    for round in 0..20_000 {
        let mut card = HOPPER.as_bytes().to_vec();
        for _ in 0..1 + below(4) {
            // Keep BEGIN and VERSION, or nearly every card is rejected early.
            let at = 26 + below(card.len() - 26);
            match below(4) {
                0 => card[at] = b":;,\\\"\r\n \t.NnFx="[below(15)],
                1 => drop(card.remove(at)),
                2 => card.insert(at, b":;,\\\"\r\n \t.NnFx="[below(15)]),
                _ => {
                    let end = (at + below(12)).min(card.len());
                    card.drain(at..end);
                }
            }
        }
        same(&card, &format!("round {round}"));
    }
}

#[test]
fn an_edit_keeps_what_it_does_not_touch() {
    let mut contact = Contact::parse(HOPPER);
    assert_eq!(contact[Field::Organization], "Navy, Dept; of");
    assert_eq!(contact[Field::Mobile], "+1 556");
    assert_eq!(contact[Field::Signal], "+49 2");
    contact.given_name = "Amazing Grace".into();
    contact[Field::Mobile].clear();
    contact[Field::Email] = "new@example.org".into();
    let card = contact.edit(HOPPER);
    for kept in [
        "N:Hopper;Amazing Grace;Brewster;Rear Adm.;\r\n",
        "EMAIL;TYPE=work:new@example.org\r\n",
        "EMAIL:second@example.org\r\n",
        "BDAY:19061209\r\n",
    ] {
        assert!(card.contains(kept), "{kept:?} missing in {card}");
    }
    assert!(!card.contains("+1 556"));
    assert_eq!(to_stored(b"").unwrap_err(), Error::Empty);
}

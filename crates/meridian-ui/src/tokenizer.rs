//! Counts tokens for the response speeds shown under a reply.

use flate2::read::ZlibDecoder;
use std::io::Read;
use std::sync::LazyLock;
use tiktoken_rs::{CoreBPE, O200K_BASE_PAT_STR};

/// The o200k_base vocabulary, written by `scripts/pack-tokenizer.py`. The copy
/// inside `tiktoken_rs` is 2.6 MB larger; calling its `o200k_base` links it in.
const VOCABULARY: &[u8] = include_bytes!("../assets/tokenizer/o200k_base.bin");
const TOKENS: usize = 199_998;

static O200K_BASE: LazyLock<CoreBPE> =
    LazyLock::new(|| read(VOCABULARY).expect("the built-in vocabulary is valid"));

/// Reads the vocabulary now, so the first count does not wait for it.
pub fn load() {
    LazyLock::force(&O200K_BASE);
}

/// How many tokens `text` is, with special tokens counted as plain text.
pub fn count(text: &str) -> usize {
    O200K_BASE.count_ordinary(text)
}

/// Each token's length, one byte per rank, then the tokens themselves.
fn read(packed: &[u8]) -> Option<CoreBPE> {
    let mut unpacked = vec![];
    ZlibDecoder::new(packed).read_to_end(&mut unpacked).ok()?;
    let (lengths, mut tokens) = unpacked.split_at_checked(TOKENS)?;
    let mut ranks = Vec::with_capacity(TOKENS);
    for (rank, length) in (0..).zip(lengths) {
        let (token, rest) = tokens.split_at_checked(usize::from(*length))?;
        ranks.push((token.to_vec(), rank));
        tokens = rest;
    }
    if !tokens.is_empty() {
        return None;
    }
    CoreBPE::new(
        ranks.into_iter().collect(),
        Default::default(),
        O200K_BASE_PAT_STR,
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pack(contents: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        encoder.write_all(contents).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn every_token_is_the_published_one() {
        let published = tiktoken_rs::o200k_base().unwrap();
        for rank in 0..TOKENS as u32 {
            assert_eq!(
                O200K_BASE.decode_bytes(&[rank]).unwrap(),
                published.decode_bytes(&[rank]).unwrap(),
                "rank {rank}"
            );
        }
        assert!(O200K_BASE.decode_bytes(&[TOKENS as u32]).is_err());
    }

    #[test]
    fn text_splits_into_the_same_tokens() {
        let published = tiktoken_rs::o200k_base().unwrap();
        for text in [
            "",
            " ",
            "Hello, world!",
            "fn main() {\n\tprintln!(\"{}\", 1_000);\r\n}\n\n\n",
            "নমস্কার, আপনি কেমন আছেন? 你好,世界。 مرحبا",
            "👩‍👩‍👧‍👦 e\u{301} \u{0} \u{fffd}",
            "a <|endoftext|> in the text is text <|endofprompt|>",
            include_str!("tokenizer.rs"),
            &"long ".repeat(20_000),
        ] {
            let tokens = published.encode_ordinary(text);
            assert_eq!(O200K_BASE.encode_ordinary(text), tokens, "{text:.60}");
            assert_eq!(count(text), tokens.len(), "{text:.60}");
        }
    }

    #[test]
    fn a_damaged_vocabulary_is_refused() {
        assert!(read(&[]).is_none());
        assert!(read(&VOCABULARY[..VOCABULARY.len() / 2]).is_none());
        let lengths = vec![1; TOKENS];
        assert!(read(&pack(&lengths[1..])).is_none(), "too few lengths");
        assert!(read(&pack(&lengths)).is_none(), "no tokens");
        let mut long = lengths.clone();
        long.extend(vec![0; TOKENS + 1]);
        assert!(read(&pack(&long)).is_none(), "bytes left over");
    }
}

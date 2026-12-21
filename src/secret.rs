use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    digest,
    rand::{SecureRandom, SystemRandom},
};
pub fn token() -> String {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).expect("OS entropy");
    hex::encode(bytes)
}
pub fn hash(key: &str) -> String {
    hex::encode(digest::digest(&digest::SHA256, key.as_bytes()))
}
pub struct Vault(LessSafeKey);
impl Vault {
    pub fn load(s: &str) -> Option<Self> {
        Some(Self(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &hex::decode(s).ok()?).ok()?,
        )))
    }
    pub fn seal(&self, id: &str, key: &str) -> Option<Vec<u8>> {
        let mut n = [0; 12];
        SystemRandom::new().fill(&mut n).ok()?;
        let mut v = key.as_bytes().to_vec();
        self.0
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(n),
                Aad::from(id.as_bytes()),
                &mut v,
            )
            .ok()?;
        Some([n.as_slice(), v.as_slice()].concat())
    }
    pub fn open(&self, id: &str, mut v: Vec<u8>) -> Option<String> {
        let (n, body) = v.split_at_mut_checked(12)?;
        let plain = self
            .0
            .open_in_place(
                Nonce::try_assume_unique_for_key(n).ok()?,
                Aad::from(id.as_bytes()),
                body,
            )
            .ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}
#[test]
fn vault_roundtrip() {
    let v = Vault::load(&token()).unwrap();
    let ciphertext = v.seal("account", "fixture").unwrap();
    assert!(v.open("other", ciphertext.clone()).is_none());
    assert_eq!(v.open("account", ciphertext).unwrap(), "fixture");
}

//! Web Push の暗号: 本文の暗号化 (RFC 8291、`aes128gcm`) と VAPID の署名 (RFC 8292)。原始的な暗号は ring を使う。

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use ring::{aead, agreement, hkdf};
use serde_json::json;

/// 本文の record size。1 record で送るので、平文は区切りの 1 バイトと tag の分だけこれより短い。
const RECORD_SIZE: u32 = 4096;
const TAG_LENGTH: usize = 16;
const POINT_LENGTH: usize = 65;
const AUTH_LENGTH: usize = 16;
/// VAPID の JWT の有効時間。仕様の上限は 24 時間。
const TOKEN_HOURS: i64 = 12;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum CryptoError {
    #[error("the subscription keys are not valid")]
    InvalidKeys,
    #[error("the VAPID key is not valid")]
    InvalidVapidKey,
    #[error("encryption failed")]
    Failed,
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand<const N: usize>(prk: &hkdf::Prk, info: &[&[u8]]) -> Result<[u8; N], CryptoError> {
    let mut out = [0; N];
    prk.expand(info, Length(N))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| CryptoError::Failed)?;
    Ok(out)
}

/// `plaintext` を、購読の公開鍵 `ua_public` (65 バイト) と `auth` (16 バイト) 宛てに暗号化した本文にする。
///
/// `salt` は送信ごとに新しい乱数を渡す。一時鍵は `rng` から作る。
pub(crate) fn encrypt(
    rng: &dyn SecureRandom,
    salt: [u8; 16],
    ua_public: &[u8],
    auth: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ua_public.len() != POINT_LENGTH || auth.len() != AUTH_LENGTH {
        return Err(CryptoError::InvalidKeys);
    }
    if plaintext.len() + 1 + TAG_LENGTH > RECORD_SIZE as usize {
        return Err(CryptoError::Failed);
    }
    let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, rng)
        .map_err(|_| CryptoError::Failed)?;
    let public = private
        .compute_public_key()
        .map_err(|_| CryptoError::Failed)?;
    let ikm = agreement::agree_ephemeral(
        private,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, ua_public),
        |shared| {
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, auth).extract(shared);
            expand::<32>(&prk, &[b"WebPush: info\0", ua_public, public.as_ref()])
        },
    )
    .map_err(|_| CryptoError::InvalidKeys)??;
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(&ikm);
    let key = expand::<16>(&prk, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce = expand::<12>(&prk, &[b"Content-Encoding: nonce\0"])?;
    let key = aead::UnboundKey::new(&aead::AES_128_GCM, &key).map_err(|_| CryptoError::Failed)?;
    // 0x02 は最後の record の区切り。
    let mut record = [plaintext, &[2]].concat();
    aead::LessSafeKey::new(key)
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut record,
        )
        .map_err(|_| CryptoError::Failed)?;
    let mut body = Vec::with_capacity(21 + POINT_LENGTH + record.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(POINT_LENGTH as u8);
    body.extend_from_slice(public.as_ref());
    body.extend_from_slice(&record);
    Ok(body)
}

/// VAPID の鍵の組。秘密鍵は `Debug` にも出さない。
pub(crate) struct VapidKey {
    pair: EcdsaKeyPair,
}

impl VapidKey {
    /// 新しい秘密鍵 (PKCS#8)。
    pub(crate) fn generate() -> Result<Vec<u8>, CryptoError> {
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .map(|document| document.as_ref().to_vec())
            .map_err(|_| CryptoError::Failed)
    }

    pub(crate) fn from_pkcs8(pkcs8: &[u8]) -> Result<Self, CryptoError> {
        EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8,
            &SystemRandom::new(),
        )
        .map(|pair| Self { pair })
        .map_err(|_| CryptoError::InvalidVapidKey)
    }

    /// 公開鍵 (非圧縮の 65 バイト) の base64url。ブラウザの `applicationServerKey`。
    pub(crate) fn public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref())
    }

    /// `audience` (push サービスの origin) 宛ての `Authorization` ヘッダーの値。
    pub(crate) fn authorization(
        &self,
        audience: &str,
        now: DateTime<Utc>,
    ) -> Result<String, CryptoError> {
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let signed = format!(
            "{}.{}",
            part(json!({"typ": "JWT", "alg": "ES256"})),
            part(json!({
                "aud": audience,
                "exp": (now + chrono::TimeDelta::hours(TOKEN_HOURS)).timestamp(),
                // 連絡先。利用者の情報を出さないよう、公開しているリポジトリにする。
                "sub": format!("https://github.com/{}", crate::host_update::REPOSITORY),
            })),
        );
        let signature = self
            .pair
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| CryptoError::Failed)?;
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            URL_SAFE_NO_PAD.encode(signature.as_ref()),
            self.public_key()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature;

    fn decode(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).unwrap()
    }

    // RFC 8291 の付録 A の試験値。送る側の一時鍵と salt を固定すると、本文まで一致する。
    const PLAINTEXT: &str = "V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24";
    const AS_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
    const UA_PUBLIC: &str =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    const SALT: &str = "DGv6ra1nlYgDCS1FRnbzlw";
    const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
    const BODY: &str = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN";

    #[test]
    fn encryption_matches_the_rfc_8291_example() {
        let private = decode(AS_PRIVATE);
        // ring の乱数は外から作れないので、固定値を返す試験用の実装 (非推奨扱い) を使う。
        #[allow(deprecated)]
        let rng = ring::test::rand::FixedSliceRandom { bytes: &private };
        let body = encrypt(
            &rng,
            decode(SALT).try_into().unwrap(),
            &decode(UA_PUBLIC),
            &decode(AUTH),
            &decode(PLAINTEXT),
        )
        .unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(body), BODY);
    }

    #[test]
    fn keys_of_the_wrong_shape_are_refused() {
        let rng = ring::rand::SystemRandom::new();
        let public = decode(UA_PUBLIC);
        let auth = decode(AUTH);
        let mut compressed = public[..33].to_vec();
        compressed[0] = 2;
        let mut off_curve = public.clone();
        off_curve[64] ^= 1;
        for (public, auth) in [
            (&compressed[..], &auth[..]),
            (&off_curve[..], &auth[..]),
            (&public[..], &auth[..8]),
        ] {
            assert_eq!(
                encrypt(&rng, [0; 16], public, auth, b"x"),
                Err(CryptoError::InvalidKeys)
            );
        }
    }

    #[test]
    fn the_vapid_header_is_an_es256_jwt_for_the_push_origin_that_expires_within_a_day() {
        let pkcs8 = VapidKey::generate().unwrap();
        let key = VapidKey::from_pkcs8(&pkcs8).unwrap();
        let now = Utc::now();
        let header = key
            .authorization("https://fcm.googleapis.com", now)
            .unwrap();
        let rest = header.strip_prefix("vapid t=").unwrap();
        let (token, public) = rest.split_once(", k=").unwrap();
        assert_eq!(public, key.public_key());
        let point = decode(public);
        assert_eq!((point.len(), point[0]), (65, 4));

        let parts: Vec<_> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let json = |part: &str| serde_json::from_slice::<serde_json::Value>(&decode(part)).unwrap();
        assert_eq!(
            json(parts[0]),
            serde_json::json!({"typ": "JWT", "alg": "ES256"})
        );
        let claims = json(parts[1]);
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        let exp = claims["exp"].as_i64().unwrap() - now.timestamp();
        assert!(exp > 3600 && exp <= 24 * 3600, "{exp}");
        // sub は URL か mailto。利用者のメールアドレスは使わない。
        let sub = claims["sub"].as_str().unwrap();
        assert!(sub.starts_with("https://"), "{sub}");
        assert!(!sub.contains('@'), "{sub}");

        let signed = format!("{}.{}", parts[0], parts[1]);
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &point)
            .verify(signed.as_bytes(), &decode(parts[2]))
            .expect("the signature verifies with the advertised key");
    }
}

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

use super::key_file::Protection;

/// Windows の機能（DPAPI）で暗号化する。サインインしている利用者だけが元に戻せる。
pub struct UserProtection;

impl Protection for UserProtection {
    fn protect(&self, plain: &[u8]) -> Result<Vec<u8>, String> {
        convert(plain, |input, output| unsafe {
            CryptProtectData(input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, output)
        })
    }

    fn unprotect(&self, protected: &[u8]) -> Result<Vec<u8>, String> {
        convert(protected, |input, output| unsafe {
            CryptUnprotectData(input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, output)
        })
    }
}

type Conversion = fn(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> windows::core::Result<()>;

fn convert(data: &[u8], conversion: Conversion) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    conversion(&input, &mut output).map_err(|e| e.to_string())?;
    // SAFETY: 成功したときは、cbData バイトの領域が確保されている
    let result = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe { LocalFree(Some(HLOCAL(output.pbData.cast()))) };
    Ok(result)
}

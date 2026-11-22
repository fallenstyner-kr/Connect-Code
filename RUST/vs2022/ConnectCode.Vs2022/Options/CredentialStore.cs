using System;
using System.IO;
using System.Security.Cryptography;
using System.Text;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// API 키를 DPAPI 로 암호화해 둔다 — Plan 136 D-2.
    ///
    /// <b>DialogPage 에 그냥 두면 안 된다.</b> DialogPage 는 공개 속성을 레지스트리에
    /// 그대로 쓴다. 그래서 키는 여기(파일)에 암호화해 두고, Options 화면의 속성은 읽을 때
    /// 항상 빈 문자열을 돌려준다 — 저장되는 값이 없으면 평문이 남을 자리도 없다.
    ///
    /// 복호화한 값은 <b>자식 프로세스의 환경변수로만</b> 간다. 사용자 환경 전역에 쓰면 다른
    /// 프로그램이 읽을 수 있고 지우기도 어렵다.
    ///
    /// `DataProtectionScope.CurrentUser` 라 같은 머신의 다른 사용자는 풀 수 없다. 머신을
    /// 옮기면 복호화에 실패하는데, 그때는 조용히 죽지 않고 빈 값으로 떨어져 사용자가 다시
    /// 넣게 한다 — 깨진 암호문을 들고 도는 것보다 낫다.
    /// </summary>
    public static class CredentialStore
    {
        public const string EnvironmentVariable = "CONNECT_CODE_API_KEY";

        /// <summary>DPAPI 엔트로피. 비밀이 아니라 이 앱의 저장소를 다른 것과 가르는 용도다.</summary>
        private static readonly byte[] Entropy = Encoding.UTF8.GetBytes("ConnectCode.Vs2022/api-key/v1");

        public static string DefaultPath()
        {
            var root = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return Path.Combine(root, "ConnectCode", "Vs2022", "credential.dat");
        }

        /// <summary>빈 값을 주면 저장된 키를 지운다 — 화면에서 지우는 방법이 있어야 한다.</summary>
        public static void Save(string apiKey, string path = null)
        {
            path = path ?? DefaultPath();
            if (string.IsNullOrWhiteSpace(apiKey))
            {
                Clear(path);
                return;
            }
            var dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            var plain = Encoding.UTF8.GetBytes(apiKey.Trim());
            var encrypted = ProtectedData.Protect(plain, Entropy, DataProtectionScope.CurrentUser);
            Array.Clear(plain, 0, plain.Length);
            File.WriteAllText(path, Convert.ToBase64String(encrypted), new UTF8Encoding(false));
        }

        /// <summary>없거나 풀 수 없으면 null. 예외를 위로 던지지 않는다.</summary>
        public static string Load(string path = null)
        {
            path = path ?? DefaultPath();
            if (!File.Exists(path)) return null;
            try
            {
                var encrypted = Convert.FromBase64String(File.ReadAllText(path, Encoding.UTF8).Trim());
                var plain = ProtectedData.Unprotect(encrypted, Entropy, DataProtectionScope.CurrentUser);
                return Encoding.UTF8.GetString(plain);
            }
            catch (FormatException) { return null; }      // 파일이 깨졌다
            catch (CryptographicException) { return null; } // 다른 사용자/머신이다
            catch (IOException) { return null; }
        }

        public static bool HasKey(string path = null)
        {
            return !string.IsNullOrEmpty(Load(path));
        }

        public static void Clear(string path = null)
        {
            path = path ?? DefaultPath();
            try { if (File.Exists(path)) File.Delete(path); }
            catch (IOException) { }
        }
    }
}

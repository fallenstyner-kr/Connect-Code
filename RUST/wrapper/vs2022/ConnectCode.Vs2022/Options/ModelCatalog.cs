using System;
using System.Collections.Generic;
using System.IO;
using System.Text;

namespace ConnectCode.Vs2022.Options
{
    /// <summary>
    /// 서버가 제공하는 모델 이름을 적어 둔다 — Plan 161.
    ///
    /// ## 왜 캐시인가
    ///
    /// 속성 그리드의 드롭다운은 <b>UI 스레드에서 동기로</b> 후보를 묻는다. 그 자리에서
    /// 자식 프로세스를 띄워 서버에 물으면, 서버가 느리거나 죽어 있을 때 VS 가 통째로 멈춘다.
    /// 그래서 목록은 <b>연결 확인이 도는 김에</b> 받아 두고, 드롭다운은 파일만 읽는다.
    ///
    /// ## 실패는 조용히, 그러나 거짓말은 하지 않는다
    ///
    /// 목록을 못 받으면 <b>빈 목록</b>이다. 지어내지 않고, 옛 목록을 새 것처럼 보여 주지도
    /// 않는다 — 사용자가 없는 모델을 고르면 실행이 그 자리에서 실패하고, 그때 원인을 옵션
    /// 화면과 잇지 못한다.
    /// </summary>
    public static class ModelCatalog
    {
        public static string DefaultPath()
        {
            var root = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return Path.Combine(root, "ConnectCode", "Vs2022", "models.txt");
        }

        /// <summary>`cli models` 의 출력(한 줄에 하나)을 그대로 받아 적는다.</summary>
        public static void Save(IEnumerable<string> models, string path = null)
        {
            path = path ?? DefaultPath();
            var kept = new List<string>();
            if (models != null)
            {
                foreach (var model in models)
                {
                    var trimmed = (model ?? string.Empty).Trim();
                    // 진단 줄이 섞여 들어오면 드롭다운이 문장으로 채워진다. 모델 이름에 없는
                    // 것(공백·콜론)이 있으면 버린다.
                    if (trimmed.Length == 0 || trimmed.Length > 200) continue;
                    if (trimmed.IndexOf(' ') >= 0 || trimmed.IndexOf(':') >= 0) continue;
                    if (!kept.Contains(trimmed)) kept.Add(trimmed);
                }
            }
            try
            {
                var dir = Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                File.WriteAllText(path, string.Join(Environment.NewLine, kept.ToArray()), new UTF8Encoding(false));
            }
            catch (IOException) { /* 목록을 못 적는 것이 저장을 막을 이유는 아니다 */ }
            catch (UnauthorizedAccessException) { }
        }

        public static IList<string> Load(string path = null)
        {
            path = path ?? DefaultPath();
            try
            {
                if (!File.Exists(path)) return new string[0];
                var lines = File.ReadAllLines(path, Encoding.UTF8);
                var kept = new List<string>();
                foreach (var line in lines)
                {
                    var trimmed = (line ?? string.Empty).Trim();
                    if (trimmed.Length > 0 && !kept.Contains(trimmed)) kept.Add(trimmed);
                }
                return kept;
            }
            catch (IOException) { return new string[0]; }
            catch (UnauthorizedAccessException) { return new string[0]; }
        }
    }
}

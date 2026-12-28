// Double-click entry for the Windows portable kit. No console or script runtime.
using System;
using System.Diagnostics;
using System.IO;
using System.Security.Principal;
using System.Text.RegularExpressions;
using System.Windows.Forms;

internal static class MintLauncher {
    static void EnsureLocalDirectory(string path) {
        if ((Directory.CreateDirectory(path).Attributes & FileAttributes.ReparsePoint) != 0)
            throw new IOException("配置目录不能是链接。");
    }

    [STAThread]
    static int Main(string[] args) {
        try {
            string profile = "desktop";
            if (args.Length != 0) {
                if (args.Length != 2 || args[0] != "--profile" ||
                    !Regex.IsMatch(args[1], @"\A[a-z0-9][a-z0-9_-]{0,39}\z"))
                    throw new ArgumentException("用法：TernMint.exe [--profile name]");
                profile = args[1];
            }
            string dir = AppDomain.CurrentDomain.BaseDirectory;
#if MINT_RELEASE
            const string flavor = "release";
#else
            const string flavor = "debug";
#endif
            string bin = Path.Combine(dir, "target", flavor, "tern.exe");
            // Also support running a development build from target/debug.
            if (!File.Exists(bin) && new DirectoryInfo(dir).Name == flavor &&
                new DirectoryInfo(dir).Parent.Name == "target") bin = Path.Combine(dir, "tern.exe");
            if (!File.Exists(bin))
                throw new FileNotFoundException("找不到终端程序。请完整解压 Tern Mint。");
            string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (String.IsNullOrEmpty(local)) throw new IOException("找不到本地应用数据目录。");
            using (WindowsIdentity id = WindowsIdentity.GetCurrent()) {
                bool admin = new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator);
                string key = (admin ? "admin-" : "user-") + profile;
                string config = local;
                foreach (string part in new[] { "TernMint", "Profiles", key }) {
                    config = Path.Combine(config, part);
                    EnsureLocalDirectory(config);
                }
                string web = Path.Combine(config, "WebView2");
                EnsureLocalDirectory(web);
                var start = new ProcessStartInfo(bin);
                start.UseShellExecute = false;
                start.WorkingDirectory = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
                var env = start.EnvironmentVariables;
                foreach (string name in new[] { "TERN_PANE", "TERN_PANE_SOCKET", "TERN_WINDOW_KEY",
                    "TERN_IDENTITY", "TERN_WINDOW_SOCKET", "TERN_WINDOW_PANE", "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS" })
                    env.Remove(name);
                env["TERN_MINT"] = "1";
                env["TERN_CONFIG_DIR"] = config;
                env["TERN_DAEMON_SOCKET"] = @"\\.\pipe\ternmint-" + id.User.Value + "-" + key;
                env["TERN_REPORTS"] = env["TERN_CRASH_REPORTS"] = "0";
                env["STENCIL_WEBKIT"] = "webview2";
                env["WEBVIEW2_USER_DATA_FOLDER"] = web;
                using (var child = Process.Start(start)) {
                    if (child == null) throw new IOException("无法启动终端。");
                }
            }
            return 0;
        } catch (Exception err) {
            MessageBox.Show(err.Message, "Tern Mint", MessageBoxButtons.OK, MessageBoxIcon.Error);
            return 1;
        }
    }
}

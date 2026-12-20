using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net;
using System.Threading;
using System.Windows.Forms;

internal static class Program
{
    private const string ReleaseBase = "https://github.com/Wizzit-254/Arch-Assistant-Repo/releases/download/v3.0.0/";

    private sealed class Asset
    {
        public string Name;
        public long ExpectedBytes;
        public Asset(string name, long bytes) { Name = name; ExpectedBytes = bytes; }
    }

    private static readonly Asset[] Assets = new[]
    {
        new Asset("ArchSetup.exe",   2241884L),
        new Asset("ArchSetup-1.bin", 1897757952L),
        new Asset("ArchSetup-2.bin", 1770871122L),
    };

    [STAThread]
    static int Main(string[] args)
    {
        ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);

        // If all installer files are already next to this exe, launch directly.
        string selfDir = AppDomain.CurrentDomain.BaseDirectory;
        if (AllPresent(selfDir))
        {
            return LaunchSetup(Path.Combine(selfDir, "ArchSetup.exe"), args, false, null);
        }

        string stageDir = Path.Combine(Path.GetTempPath(), "ArchAssistantSetup");
        using (var form = new SetupDownloaderForm(stageDir, args))
        {
            Application.Run(form);
            return form.ExitCode;
        }
    }

    private static bool AllPresent(string dir)
    {
        foreach (var a in Assets)
        {
            string p = Path.Combine(dir, a.Name);
            if (!File.Exists(p)) return false;
            if (new FileInfo(p).Length != a.ExpectedBytes) return false;
        }
        return true;
    }

    private static int LaunchSetup(string setupExe, string[] args, bool cleanupDir, string stageDir)
    {
        try
        {
            var psi = new ProcessStartInfo
            {
                FileName = setupExe,
                WorkingDirectory = Path.GetDirectoryName(setupExe),
                Arguments = args != null && args.Length > 0 ? string.Join(" ", args) : "",
                UseShellExecute = true
            };
            using (var proc = Process.Start(psi))
            {
                if (proc != null)
                {
                    proc.WaitForExit();
                    return proc.ExitCode;
                }
            }
            return 0;
        }
        catch (Exception ex)
        {
            MessageBox.Show("Could not launch installer:\n" + ex.Message, "Arch Assistant Setup",
                MessageBoxButtons.OK, MessageBoxIcon.Error);
            return 1;
        }
        finally
        {
            if (cleanupDir && !string.IsNullOrEmpty(stageDir))
            {
                try { if (Directory.Exists(stageDir)) Directory.Delete(stageDir, true); }
                catch { }
            }
        }
    }

    private sealed class SetupDownloaderForm : Form
    {
        private readonly string _stageDir;
        private readonly string[] _args;
        private readonly Label _title;
        private readonly Label _status;
        private readonly Label _detail;
        private readonly ProgressBar _progress;
        private readonly Button _cancelBtn;
        private volatile bool _cancelled;
        private Thread _worker;
        public int ExitCode = 0;

        public SetupDownloaderForm(string stageDir, string[] args)
        {
            _stageDir = stageDir;
            _args = args;

            Text = "Arch Assistant Setup";
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = true;
            StartPosition = FormStartPosition.CenterScreen;
            ClientSize = new Size(480, 195);
            BackColor = Color.FromArgb(20, 22, 26);
            ForeColor = Color.FromArgb(240, 242, 245);
            Font = new Font("Segoe UI", 9.5f);

            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            _title = new Label
            {
                Text = "Arch Assistant Setup",
                Font = new Font("Segoe UI Semibold", 13f),
                ForeColor = Color.White,
                Location = new Point(24, 20),
                Size = new Size(432, 28)
            };

            _status = new Label
            {
                Text = "Preparing installer files...",
                ForeColor = Color.FromArgb(200, 206, 214),
                Location = new Point(24, 54),
                Size = new Size(432, 22)
            };

            _progress = new ProgressBar
            {
                Location = new Point(24, 84),
                Size = new Size(432, 22),
                Minimum = 0,
                Maximum = 1000,
                Style = ProgressBarStyle.Continuous
            };

            _detail = new Label
            {
                Text = "Connecting...",
                ForeColor = Color.FromArgb(150, 158, 168),
                Location = new Point(24, 114),
                Size = new Size(432, 20)
            };

            _cancelBtn = new Button
            {
                Text = "Cancel",
                Location = new Point(366, 148),
                Size = new Size(90, 30),
                FlatStyle = FlatStyle.Flat,
                BackColor = Color.FromArgb(42, 46, 54),
                ForeColor = Color.White
            };
            _cancelBtn.FlatAppearance.BorderColor = Color.FromArgb(70, 76, 88);
            _cancelBtn.Click += (s, e) =>
            {
                _cancelled = true;
                _cancelBtn.Enabled = false;
                _status.Text = "Cancelling...";
            };

            Controls.AddRange(new Control[] { _title, _status, _progress, _detail, _cancelBtn });
            Shown += (s, e) => StartDownload();
            FormClosing += (s, e) => { _cancelled = true; };
        }

        private void StartDownload()
        {
            _worker = new Thread(Run) { IsBackground = true };
            _worker.Start();
        }

        private void Ui(Action a)
        {
            if (IsDisposed) return;
            try { BeginInvoke(a); } catch { }
        }

        private void Run()
        {
            try
            {
                Directory.CreateDirectory(_stageDir);

                long totalBytes = 0;
                foreach (var a in Assets) totalBytes += a.ExpectedBytes;

                long completedBefore = 0;
                byte[] buf = new byte[1024 * 256];

                for (int i = 0; i < Assets.Length; i++)
                {
                    if (_cancelled) { ExitCode = 1; Ui(Close); return; }

                    Asset a = Assets[i];
                    string target = Path.Combine(_stageDir, a.Name);
                    string part = target + ".part";

                    if (File.Exists(target) && new FileInfo(target).Length == a.ExpectedBytes)
                    {
                        completedBefore += a.ExpectedBytes;
                        continue;
                    }

                    Ui(() =>
                    {
                        _status.Text = string.Format("Downloading setup package ({0}/{1}): {2}", i + 1, Assets.Length, a.Name);
                    });

                    var req = (HttpWebRequest)WebRequest.Create(ReleaseBase + a.Name);
                    req.UserAgent = "ArchAssistantSetup/3.0";
                    req.Timeout = 30000;
                    req.ReadWriteTimeout = 30000;

                    using (var resp = (HttpWebResponse)req.GetResponse())
                    using (var stream = resp.GetResponseStream())
                    using (var fs = new FileStream(part, FileMode.Create, FileAccess.Write, FileShare.None))
                    {
                        long fileDone = 0;
                        DateTime lastUi = DateTime.MinValue;
                        int read;
                        while ((read = stream.Read(buf, 0, buf.Length)) > 0)
                        {
                            if (_cancelled) { ExitCode = 1; Ui(Close); return; }
                            fs.Write(buf, 0, read);
                            fileDone += read;

                            if ((DateTime.UtcNow - lastUi).TotalMilliseconds >= 120)
                            {
                                lastUi = DateTime.UtcNow;
                                long overall = completedBefore + fileDone;
                                int permille = (int)Math.Min(1000, (overall * 1000L) / totalBytes);
                                double doneGb = overall / (1024.0 * 1024.0 * 1024.0);
                                double totGb = totalBytes / (1024.0 * 1024.0 * 1024.0);
                                Ui(() =>
                                {
                                    _progress.Value = permille;
                                    _detail.Text = string.Format("{0:F2} GB / {1:F2} GB ({2:F1}%)", doneGb, totGb, permille / 10.0);
                                });
                            }
                        }
                    }

                    if (File.Exists(target)) File.Delete(target);
                    File.Move(part, target);
                    completedBefore += a.ExpectedBytes;
                }

                Ui(() =>
                {
                    _progress.Value = 1000;
                    _status.Text = "Launching guided setup wizard...";
                    _detail.Text = "Please follow the Arch Assistant Setup wizard.";
                    Hide();
                });

                ExitCode = LaunchSetup(Path.Combine(_stageDir, "ArchSetup.exe"), _args, true, _stageDir);
                Ui(Close);
            }
            catch (Exception ex)
            {
                if (!_cancelled)
                {
                    Ui(() =>
                    {
                        MessageBox.Show(this,
                            "Download failed: " + ex.Message + "\n\nCheck your internet connection and try again.",
                            "Arch Assistant Setup", MessageBoxButtons.OK, MessageBoxIcon.Error);
                        ExitCode = 1;
                        Close();
                    });
                }
            }
        }
    }
}

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Net;
using System.Reflection;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

// ------------------------------------------------------------------------------------------------
//  Arch Assistant Setup
//
//  A small, Tor-style wizard: choose the language, choose the folder, install.
//  The application itself travels in a set of "Arch Setup Data N.bin" files next to this
//  executable (E: is FAT32, so the 9 GB payload cannot live in one file).
//
//  During the install it silently prepares the runtimes, unpacks the complete
//  Arch-Assistant-App folder, writes the machine-specific configuration, imports the online
//  access credential into this machine's DPAPI store, and creates the desktop shortcuts.
// ------------------------------------------------------------------------------------------------

internal sealed class LangOption
{
    public readonly string Code;
    public readonly string Name;

    public LangOption(string code, string name)
    {
        Code = code;
        Name = name;
    }

    public override string ToString()
    {
        return Name;
    }
}

internal sealed class Strings
{
    public string Title;
    public string Welcome;
    public string WelcomeText;
    public string Language;
    public string ChooseLanguage;
    public string Location;
    public string LocationText;
    public string Destination;
    public string Browse;
    public string Install;
    public string Back;
    public string Next;
    public string Cancel;
    public string Installing;
    public string PleaseWait;
    public string Preparing;
    public string Runtimes;
    public string Unpacking;
    public string Configuring;
    public string Shortcuts;
    public string Done;
    public string DoneText;
    public string Launch;
    public string Finish;
    public string Failed;
    public string MissingParts;
    public string Space;
    public string NoSpace;
}

internal static class Lang
{
    public static readonly LangOption[] All = new LangOption[]
    {
        new LangOption("en", "English"),
        new LangOption("sw", "Kiswahili"),
        new LangOption("fr", "Français"),
        new LangOption("es", "Español"),
        new LangOption("de", "Deutsch"),
        new LangOption("pt", "Português"),
        new LangOption("ru", "Русский"),
        new LangOption("zh", "中文")
    };

    public static Strings Get(string code)
    {
        switch (code)
        {
            case "sw": return Swahili();
            case "fr": return French();
            case "es": return Spanish();
            case "de": return German();
            case "pt": return Portuguese();
            case "ru": return Russian();
            case "zh": return Chinese();
            default: return English();
        }
    }

    static Strings English()
    {
        return new Strings
        {
            Title = "Arch Assistant Setup",
            Welcome = "Welcome to the Arch Assistant Setup",
            WelcomeText = "This wizard will install Arch Assistant and everything it needs to run on this computer.",
            Language = "Language",
            ChooseLanguage = "Choose the language for the setup.",
            Location = "Choose Install Location",
            LocationText = "Arch Assistant will be installed in the following folder. To install in a different folder, click Browse and select another folder.",
            Destination = "Destination folder",
            Browse = "Browse...",
            Install = "Install",
            Back = "Back",
            Next = "Next",
            Cancel = "Cancel",
            Installing = "Installing",
            PleaseWait = "Please wait while Arch Assistant is being installed.",
            Preparing = "Preparing...",
            Runtimes = "Installing the required runtimes...",
            Unpacking = "Installing Arch Assistant...",
            Configuring = "Configuring...",
            Shortcuts = "Creating shortcuts...",
            Done = "Completing the Arch Assistant Setup",
            DoneText = "Arch Assistant has been installed on your computer.",
            Launch = "Launch Arch Assistant",
            Finish = "Finish",
            Failed = "Setup could not finish",
            MissingParts = "The Arch-Assistant-App folder was not found next to this installer. Keep the folder and this installer together and run it again.",
            Space = "Space required",
            NoSpace = "There is not enough free space on this drive. Choose another folder."
        };
    }

    static Strings Swahili()
    {
        return new Strings
        {
            Title = "Usanidi wa Arch Assistant",
            Welcome = "Karibu kwenye Usanidi wa Arch Assistant",
            WelcomeText = "Kichawi hiki kitasakinisha Arch Assistant na kila kitu kinachohitajika ili kifanye kazi kwenye kompyuta hii.",
            Language = "Lugha",
            ChooseLanguage = "Chagua lugha ya usanidi.",
            Location = "Chagua Mahali pa Kusakinisha",
            LocationText = "Arch Assistant itasakinishwa kwenye folda ifuatayo. Ili kusakinisha kwenye folda nyingine, bofya Browse na uchague folda nyingine.",
            Destination = "Folda ya kusakinisha",
            Browse = "Chagua...",
            Install = "Sakinisha",
            Back = "Rudi",
            Next = "Endelea",
            Cancel = "Ghairi",
            Installing = "Inasakinisha",
            PleaseWait = "Tafadhali subiri wakati Arch Assistant inasakinishwa.",
            Preparing = "Inajiandaa...",
            Runtimes = "Inasakinisha mazingira yanayohitajika...",
            Unpacking = "Inasakinisha Arch Assistant...",
            Configuring = "Inasanidi...",
            Shortcuts = "Inaunda njia za mkato...",
            Done = "Kukamilisha Usanidi wa Arch Assistant",
            DoneText = "Arch Assistant imesakinishwa kwenye kompyuta yako.",
            Launch = "Anzisha Arch Assistant",
            Finish = "Maliza",
            Failed = "Usanidi haukuweza kukamilika",
            MissingParts = "Folda ya Arch-Assistant-App haipo karibu na kisanidi hiki. Weka folda na kisanidi pamoja na uendeshe tena.",
            Space = "Nafasi inayohitajika",
            NoSpace = "Hakuna nafasi ya kutosha kwenye hifadhi hii. Chagua folda nyingine."
        };
    }

    static Strings French()
    {
        return new Strings
        {
            Title = "Installation d'Arch Assistant",
            Welcome = "Bienvenue dans l'installation d'Arch Assistant",
            WelcomeText = "Cet assistant va installer Arch Assistant et tout ce dont il a besoin pour fonctionner sur cet ordinateur.",
            Language = "Langue",
            ChooseLanguage = "Choisissez la langue de l'installation.",
            Location = "Choisir le dossier d'installation",
            LocationText = "Arch Assistant sera installé dans le dossier suivant. Pour l'installer ailleurs, cliquez sur Parcourir et choisissez un autre dossier.",
            Destination = "Dossier de destination",
            Browse = "Parcourir...",
            Install = "Installer",
            Back = "Retour",
            Next = "Suivant",
            Cancel = "Annuler",
            Installing = "Installation",
            PleaseWait = "Veuillez patienter pendant l'installation d'Arch Assistant.",
            Preparing = "Préparation...",
            Runtimes = "Installation des environnements requis...",
            Unpacking = "Installation d'Arch Assistant...",
            Configuring = "Configuration...",
            Shortcuts = "Création des raccourcis...",
            Done = "Fin de l'installation d'Arch Assistant",
            DoneText = "Arch Assistant a été installé sur votre ordinateur.",
            Launch = "Lancer Arch Assistant",
            Finish = "Terminer",
            Failed = "L'installation n'a pas pu se terminer",
            MissingParts = "Le dossier Arch-Assistant-App est introuvable à côté de cet installateur. Gardez le dossier et l’installateur ensemble, puis relancez.",
            Space = "Espace requis",
            NoSpace = "Il n'y a pas assez d'espace libre sur ce disque. Choisissez un autre dossier."
        };
    }

    static Strings Spanish()
    {
        return new Strings
        {
            Title = "Instalación de Arch Assistant",
            Welcome = "Bienvenido a la instalación de Arch Assistant",
            WelcomeText = "Este asistente instalará Arch Assistant y todo lo que necesita para funcionar en este equipo.",
            Language = "Idioma",
            ChooseLanguage = "Elige el idioma de la instalación.",
            Location = "Elegir carpeta de instalación",
            LocationText = "Arch Assistant se instalará en la siguiente carpeta. Para instalarlo en otra, haz clic en Examinar y elige otra carpeta.",
            Destination = "Carpeta de destino",
            Browse = "Examinar...",
            Install = "Instalar",
            Back = "Atrás",
            Next = "Siguiente",
            Cancel = "Cancelar",
            Installing = "Instalando",
            PleaseWait = "Espera mientras se instala Arch Assistant.",
            Preparing = "Preparando...",
            Runtimes = "Instalando los entornos necesarios...",
            Unpacking = "Instalando Arch Assistant...",
            Configuring = "Configurando...",
            Shortcuts = "Creando accesos directos...",
            Done = "Finalizando la instalación de Arch Assistant",
            DoneText = "Arch Assistant se ha instalado en tu equipo.",
            Launch = "Iniciar Arch Assistant",
            Finish = "Finalizar",
            Failed = "La instalación no pudo terminar",
            MissingParts = "No se encontró la carpeta Arch-Assistant-App junto a este instalador. Mantén la carpeta y el instalador juntos y vuelve a ejecutarlo.",
            Space = "Espacio necesario",
            NoSpace = "No hay suficiente espacio libre en esta unidad. Elige otra carpeta."
        };
    }

    static Strings German()
    {
        return new Strings
        {
            Title = "Arch Assistant Setup",
            Welcome = "Willkommen beim Arch Assistant Setup",
            WelcomeText = "Dieser Assistent installiert Arch Assistant und alles, was zum Ausführen auf diesem Computer nötig ist.",
            Language = "Sprache",
            ChooseLanguage = "Wählen Sie die Sprache für das Setup.",
            Location = "Installationsordner wählen",
            LocationText = "Arch Assistant wird im folgenden Ordner installiert. Um einen anderen Ordner zu wählen, klicken Sie auf Durchsuchen.",
            Destination = "Zielordner",
            Browse = "Durchsuchen...",
            Install = "Installieren",
            Back = "Zurück",
            Next = "Weiter",
            Cancel = "Abbrechen",
            Installing = "Installation",
            PleaseWait = "Bitte warten Sie, während Arch Assistant installiert wird.",
            Preparing = "Vorbereitung...",
            Runtimes = "Erforderliche Laufzeitumgebungen werden installiert...",
            Unpacking = "Arch Assistant wird installiert...",
            Configuring = "Konfiguration...",
            Shortcuts = "Verknüpfungen werden erstellt...",
            Done = "Arch Assistant Setup abschließen",
            DoneText = "Arch Assistant wurde auf Ihrem Computer installiert.",
            Launch = "Arch Assistant starten",
            Finish = "Fertig stellen",
            Failed = "Das Setup konnte nicht abgeschlossen werden",
            MissingParts = "Der Ordner Arch-Assistant-App wurde neben diesem Setup nicht gefunden. Legen Sie den Ordner und das Setup zusammen und starten Sie es erneut.",
            Space = "Benötigter Speicherplatz",
            NoSpace = "Auf diesem Laufwerk ist nicht genügend freier Speicherplatz. Wählen Sie einen anderen Ordner."
        };
    }

    static Strings Portuguese()
    {
        return new Strings
        {
            Title = "Instalação do Arch Assistant",
            Welcome = "Bem-vindo à instalação do Arch Assistant",
            WelcomeText = "Este assistente irá instalar o Arch Assistant e tudo o que ele precisa para funcionar neste computador.",
            Language = "Idioma",
            ChooseLanguage = "Escolha o idioma da instalação.",
            Location = "Escolher pasta de instalação",
            LocationText = "O Arch Assistant será instalado na pasta abaixo. Para instalar em outra pasta, clique em Procurar e escolha outra.",
            Destination = "Pasta de destino",
            Browse = "Procurar...",
            Install = "Instalar",
            Back = "Voltar",
            Next = "Avançar",
            Cancel = "Cancelar",
            Installing = "Instalando",
            PleaseWait = "Aguarde enquanto o Arch Assistant é instalado.",
            Preparing = "Preparando...",
            Runtimes = "Instalando os ambientes necessários...",
            Unpacking = "Instalando o Arch Assistant...",
            Configuring = "Configurando...",
            Shortcuts = "Criando atalhos...",
            Done = "Concluindo a instalação do Arch Assistant",
            DoneText = "O Arch Assistant foi instalado no seu computador.",
            Launch = "Iniciar o Arch Assistant",
            Finish = "Concluir",
            Failed = "A instalação não pôde ser concluída",
            MissingParts = "A pasta Arch-Assistant-App não foi encontrada ao lado deste instalador. Mantenha a pasta e o instalador juntos e execute novamente.",
            Space = "Espaço necessário",
            NoSpace = "Não há espaço livre suficiente nesta unidade. Escolha outra pasta."
        };
    }

    static Strings Russian()
    {
        return new Strings
        {
            Title = "Установка Arch Assistant",
            Welcome = "Добро пожаловать в программу установки Arch Assistant",
            WelcomeText = "Этот мастер установит Arch Assistant и всё необходимое для его работы на этом компьютере.",
            Language = "Язык",
            ChooseLanguage = "Выберите язык программы установки.",
            Location = "Выбор папки установки",
            LocationText = "Arch Assistant будет установлен в следующую папку. Чтобы выбрать другую папку, нажмите «Обзор».",
            Destination = "Папка установки",
            Browse = "Обзор...",
            Install = "Установить",
            Back = "Назад",
            Next = "Далее",
            Cancel = "Отмена",
            Installing = "Установка",
            PleaseWait = "Подождите, идёт установка Arch Assistant.",
            Preparing = "Подготовка...",
            Runtimes = "Установка необходимых сред...",
            Unpacking = "Установка Arch Assistant...",
            Configuring = "Настройка...",
            Shortcuts = "Создание ярлыков...",
            Done = "Завершение установки Arch Assistant",
            DoneText = "Arch Assistant установлен на вашем компьютере.",
            Launch = "Запустить Arch Assistant",
            Finish = "Готово",
            Failed = "Не удалось завершить установку",
            MissingParts = "Папка Arch-Assistant-App не найдена рядом с этим установщиком. Держите папку и установщик вместе и запустите его снова.",
            Space = "Требуется",
            NoSpace = "На этом диске недостаточно свободного места. Выберите другую папку."
        };
    }

    static Strings Chinese()
    {
        return new Strings
        {
            Title = "Arch Assistant 安装程序",
            Welcome = "欢迎使用 Arch Assistant 安装程序",
            WelcomeText = "此向导将安装 Arch Assistant 以及它在这台电脑上运行所需的所有组件。",
            Language = "语言",
            ChooseLanguage = "选择安装程序的语言。",
            Location = "选择安装位置",
            LocationText = "Arch Assistant 将安装到以下文件夹。要安装到其他文件夹，请单击“浏览”并选择另一个文件夹。",
            Destination = "目标文件夹",
            Browse = "浏览...",
            Install = "安装",
            Back = "上一步",
            Next = "下一步",
            Cancel = "取消",
            Installing = "正在安装",
            PleaseWait = "正在安装 Arch Assistant，请稍候。",
            Preparing = "正在准备...",
            Runtimes = "正在安装所需的运行环境...",
            Unpacking = "正在安装 Arch Assistant...",
            Configuring = "正在配置...",
            Shortcuts = "正在创建快捷方式...",
            Done = "正在完成 Arch Assistant 安装",
            DoneText = "Arch Assistant 已安装到您的电脑。",
            Launch = "启动 Arch Assistant",
            Finish = "完成",
            Failed = "安装无法完成",
            MissingParts = "在此安装程序旁边找不到 Arch-Assistant-App 文件夹。请将文件夹和安装程序放在一起，然后重新运行。",
            Space = "所需空间",
            NoSpace = "此驱动器没有足够的可用空间。请选择其他文件夹。"
        };
    }
}

internal sealed class LimitedStream : Stream
{
    readonly Stream inner;
    long left;

    public LimitedStream(Stream inner, long length)
    {
        this.inner = inner;
        this.left = length;
    }

    public override int Read(byte[] buffer, int offset, int count)
    {
        if (left <= 0) return 0;
        int n = inner.Read(buffer, offset, (int)Math.Min(count, left));
        if (n > 0) left -= n;
        return n;
    }

    public override bool CanRead { get { return true; } }
    public override bool CanSeek { get { return false; } }
    public override bool CanWrite { get { return false; } }
    public override long Length { get { return left; } }
    public override long Position { get { return 0; } set { throw new NotSupportedException(); } }
    public override void Flush() { }
    public override long Seek(long offset, SeekOrigin origin) { throw new NotSupportedException(); }
    public override void SetLength(long value) { throw new NotSupportedException(); }
    public override void Write(byte[] buffer, int offset, int count) { throw new NotSupportedException(); }

    protected override void Dispose(bool disposing)
    {
        // The part stream belongs to the extractor; leave it open.
        base.Dispose(disposing);
    }
}

internal static class Payload
{
    const int HeaderSize = 32;

    public static string[] FindParts(string dir)
    {
        string[] all;
        try { all = Directory.GetFiles(dir, "Arch Setup Data*.bin"); }
        catch { return new string[0]; }
        Array.Sort(all, CompareParts);
        return all;
    }

    static int CompareParts(string a, string b)
    {
        return PartNumber(a).CompareTo(PartNumber(b));
    }

    static int PartNumber(string path)
    {
        string name = Path.GetFileNameWithoutExtension(path);
        int i = name.LastIndexOf(' ');
        if (i >= 0)
        {
            int v;
            if (int.TryParse(name.Substring(i + 1), out v)) return v;
        }
        return 0;
    }

    public static void Measure(string[] parts, out int entries, out long bytes)
    {
        entries = 0;
        bytes = 0;
        foreach (string part in parts)
        {
            using (FileStream fs = Open(part))
            {
                byte[] header = new byte[HeaderSize];
                ReadExact(fs, header, 0, HeaderSize);
                CheckHeader(header, parts.Length, part);
                ulong count = BitConverter.ToUInt64(header, 16);
                for (ulong i = 0; i < count; i++)
                {
                    int pathLen = ReadUInt16(fs);
                    Skip(fs, pathLen);
                    byte[] meta = new byte[24];
                    ReadExact(fs, meta, 0, 24);
                    long orig = (long)BitConverter.ToUInt64(meta, 0);
                    long stored = (long)BitConverter.ToUInt64(meta, 8);
                    Skip(fs, stored);
                    entries++;
                    bytes += orig;
                }
            }
        }
    }

    public static void Extract(string[] parts, string destRoot, Action<int, string> progress)
    {
        int totalEntries;
        long totalBytes;
        Measure(parts, out totalEntries, out totalBytes);

        string destFull = Path.GetFullPath(destRoot);
        Directory.CreateDirectory(destFull);

        int lastPct = -1;
        long doneBytes = 0;
        DateTime lastTime = DateTime.MinValue;

        foreach (string part in parts)
        {
            using (FileStream fs = Open(part))
            {
                byte[] header = new byte[HeaderSize];
                ReadExact(fs, header, 0, HeaderSize);
                CheckHeader(header, parts.Length, part);
                ulong count = BitConverter.ToUInt64(header, 16);

                for (ulong i = 0; i < count; i++)
                {
                    int pathLen = ReadUInt16(fs);
                    byte[] pathBuf = new byte[pathLen];
                    ReadExact(fs, pathBuf, 0, pathLen);
                    string rel = Encoding.UTF8.GetString(pathBuf).Replace('/', Path.DirectorySeparatorChar);

                    byte[] meta = new byte[24];
                    ReadExact(fs, meta, 0, 24);
                    long orig = (long)BitConverter.ToUInt64(meta, 0);
                    long stored = (long)BitConverter.ToUInt64(meta, 8);
                    byte method = meta[16];
                    long dataStart = fs.Position;

                    string outPath = Path.GetFullPath(Path.Combine(destFull, rel));
                    if (!outPath.StartsWith(destFull + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase) &&
                        !string.Equals(outPath, destFull, StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException("Unsafe path in setup data: " + rel);

                    string dir = Path.GetDirectoryName(outPath);
                    if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);

                    using (FileStream outFs = new FileStream(outPath, FileMode.Create, FileAccess.Write, FileShare.None, 1 << 20))
                    {
                        if (method == 0)
                        {
                            CopyStored(fs, outFs, stored, delegate(long n)
                            {
                                doneBytes += n;
                                Report(progress, totalBytes, doneBytes, rel, ref lastPct, ref lastTime, false);
                            });
                        }
                        else if (method == 1)
                        {
                            using (LimitedStream limited = new LimitedStream(fs, stored))
                            using (DeflateStream deflate = new DeflateStream(limited, CompressionMode.Decompress))
                            {
                                byte[] buffer = new byte[1 << 20];
                                while (true)
                                {
                                    int n = deflate.Read(buffer, 0, buffer.Length);
                                    if (n <= 0) break;
                                    outFs.Write(buffer, 0, n);
                                    doneBytes += n;
                                    Report(progress, totalBytes, doneBytes, rel, ref lastPct, ref lastTime, false);
                                }
                            }
                        }
                        else
                        {
                            throw new InvalidDataException("Unknown compression method in setup data: " + method);
                        }

                        if (outFs.Length != orig)
                            throw new InvalidDataException("The setup data for " + rel + " is incomplete.");
                    }

                    fs.Position = dataStart + stored;
                    Report(progress, totalBytes, doneBytes, rel, ref lastPct, ref lastTime, true);
                }
            }
        }
    }

    static void Report(Action<int, string> progress, long totalBytes, long doneBytes,
                       string rel, ref int lastPct, ref DateTime lastTime, bool force)
    {
        if (progress == null) return;
        int pct = totalBytes > 0 ? (int)(doneBytes * 100 / totalBytes) : 0;
        if (pct > 100) pct = 100;
        DateTime now = DateTime.UtcNow;
        if (!force && pct == lastPct && (now - lastTime).TotalMilliseconds < 200) return;
        lastPct = pct;
        lastTime = now;
        progress(pct, Path.GetFileName(rel));
    }

    static void CopyStored(Stream src, Stream dst, long count, Action<long> advance)
    {
        byte[] buffer = new byte[1 << 20];
        long left = count;
        while (left > 0)
        {
            int n = src.Read(buffer, 0, (int)Math.Min(buffer.Length, left));
            if (n <= 0) throw new EndOfStreamException("The setup data is incomplete.");
            dst.Write(buffer, 0, n);
            left -= n;
            if (advance != null) advance(n);
        }
    }

    static FileStream Open(string path)
    {
        return new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 1 << 20);
    }

    static void CheckHeader(byte[] header, int partCount, string part)
    {
        if (header[0] != (byte)'A' || header[1] != (byte)'R' || header[2] != (byte)'C' ||
            header[3] != (byte)'H' || header[4] != (byte)'P' || header[5] != (byte)'A' ||
            header[6] != (byte)'Y' || header[7] != (byte)'1')
            throw new InvalidDataException("Not an Arch setup data file: " + part);
        uint declared = BitConverter.ToUInt32(header, 12);
        if (declared != 0 && declared != partCount)
            throw new InvalidDataException("The Arch setup data files are incomplete (" + partCount + " of " + declared + ").");
    }

    static int ReadUInt16(Stream s)
    {
        byte[] b = new byte[2];
        ReadExact(s, b, 0, 2);
        return BitConverter.ToUInt16(b, 0);
    }

    static void ReadExact(Stream s, byte[] buffer, int offset, int count)
    {
        int done = 0;
        while (done < count)
        {
            int n = s.Read(buffer, offset + done, count - done);
            if (n <= 0) throw new EndOfStreamException("The setup data ended unexpectedly.");
            done += n;
        }
    }

    static void Skip(Stream s, long count)
    {
        if (count <= 0) return;
        s.Seek(count, SeekOrigin.Current);
    }
}

internal static class Setup
{
    public const string AppFolder = "Arch-Assistant-App";

    public static string InstallerDir
    {
        get
        {
            return Path.GetDirectoryName(Application.ExecutablePath) ??
                   Path.GetPathRoot(Application.ExecutablePath);
        }
    }

    public static string FindPayload()
    {
        string dir = InstallerDir.TrimEnd(Path.DirectorySeparatorChar);
        string direct = Path.Combine(dir, AppFolder);
        if (Directory.Exists(direct)) return direct;

        string parent = Path.GetDirectoryName(dir);
        if (!string.IsNullOrEmpty(parent))
        {
            string up = Path.Combine(parent, AppFolder);
            if (Directory.Exists(up)) return up;
        }
        return null;
    }

    public static long DirectorySize(string path)
    {
        long total = 0;
        try
        {
            foreach (string f in Directory.EnumerateFiles(path, "*", SearchOption.AllDirectories))
            {
                try { total += new FileInfo(f).Length; }
                catch { }
            }
        }
        catch { }
        return total;
    }

    public static void CopyTree(string src, string dst, Action<int, string> progress)
    {
        string srcFull = Path.GetFullPath(src).TrimEnd(Path.DirectorySeparatorChar);
        string dstFull = Path.GetFullPath(dst).TrimEnd(Path.DirectorySeparatorChar);
        if (dstFull.StartsWith(srcFull + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("The destination cannot be inside the source folder.");

        List<string> files = new List<string>();
        long total = 0;
        foreach (string f in Directory.EnumerateFiles(srcFull, "*", SearchOption.AllDirectories))
        {
            files.Add(f);
            try { total += new FileInfo(f).Length; }
            catch { }
        }

        Directory.CreateDirectory(dstFull);
        foreach (string d in Directory.EnumerateDirectories(srcFull, "*", SearchOption.AllDirectories))
        {
            string rel = d.Substring(srcFull.Length).TrimStart(Path.DirectorySeparatorChar);
            Directory.CreateDirectory(Path.Combine(dstFull, rel));
        }

        long done = 0;
        int lastPct = -1;
        DateTime lastTime = DateTime.MinValue;
        foreach (string f in files)
        {
            string rel = f.Substring(srcFull.Length).TrimStart(Path.DirectorySeparatorChar);
            string outPath = Path.Combine(dstFull, rel);
            string dir = Path.GetDirectoryName(outPath);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);

            using (FileStream input = new FileStream(f, FileMode.Open, FileAccess.Read, FileShare.Read, 1 << 20))
            using (FileStream output = new FileStream(outPath, FileMode.Create, FileAccess.Write, FileShare.None, 1 << 20))
            {
                byte[] buffer = new byte[1 << 20];
                while (true)
                {
                    int n = input.Read(buffer, 0, buffer.Length);
                    if (n <= 0) break;
                    output.Write(buffer, 0, n);
                    done += n;

                    if (progress != null)
                    {
                        int pct = total > 0 ? (int)(done * 100 / total) : 0;
                        DateTime now = DateTime.UtcNow;
                        if (pct != lastPct || (now - lastTime).TotalMilliseconds > 500)
                        {
                            lastPct = pct;
                            lastTime = now;
                            progress(pct, rel);
                        }
                    }
                }
            }
            try { File.SetLastWriteTimeUtc(outPath, File.GetLastWriteTimeUtc(f)); }
            catch { }
        }
        if (progress != null) progress(100, "");
    }

    public static bool IsAdmin()
    {
        try
        {
            WindowsIdentity id = WindowsIdentity.GetCurrent();
            WindowsPrincipal p = new WindowsPrincipal(id);
            return p.IsInRole(WindowsBuiltInRole.Administrator);
        }
        catch { return false; }
    }

    public static bool FileInSystem(string relative, string file)
    {
        try
        {
            string sys = Environment.GetFolderPath(Environment.SpecialFolder.System);
            return File.Exists(Path.Combine(Path.Combine(sys, relative), file));
        }
        catch { return false; }
    }

    public static bool CommandExists(string name)
    {
        string paths = Environment.GetEnvironmentVariable("PATH") ?? "";
        foreach (string p in paths.Split(';'))
        {
            if (string.IsNullOrWhiteSpace(p)) continue;
            string dir = p.Trim().Trim('"');
            // %LOCALAPPDATA%\Microsoft\WindowsApps holds Store execution
            // aliases (python.exe, python3.exe) that are not real runtimes.
            if (dir.IndexOf(@"\WindowsApps", StringComparison.OrdinalIgnoreCase) >= 0) continue;
            try { if (File.Exists(Path.Combine(dir, name))) return true; }
            catch { }
        }
        return false;
    }

    public static int NetFxRelease()
    {
        try
        {
            using (RegistryKey sub = Registry.LocalMachine.OpenSubKey(
                @"SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full"))
            {
                if (sub == null) return 0;
                object v = sub.GetValue("Release");
                return v == null ? 0 : Convert.ToInt32(v);
            }
        }
        catch { return 0; }
    }

    static bool HasVCRuntime()
    {
        try
        {
            using (RegistryKey k = Registry.LocalMachine.OpenSubKey(
                @"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64"))
            {
                if (k != null && Convert.ToInt32(k.GetValue("Installed", 0)) == 1) return true;
            }
        }
        catch { }
        return FileInSystem("", "msvcp140.dll");
    }

    static bool HasDotNet48()
    {
        return NetFxRelease() >= 528040;
    }

    static bool HasPython()
    {
        if (CommandExists("python.exe")) return true;
        string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (File.Exists(Path.Combine(local, @"Programs\Python\Python312\python.exe"))) return true;
        if (File.Exists(@"C:\Python312\python.exe")) return true;
        string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        if (File.Exists(Path.Combine(pf, @"Python312\python.exe"))) return true;
        foreach (RegistryKey root in new RegistryKey[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            try
            {
                using (RegistryKey k = root.OpenSubKey(@"SOFTWARE\Python\PythonCore\3.12\InstallPath"))
                {
                    if (k != null)
                    {
                        object v = k.GetValue(null);
                        if (v != null && File.Exists(Path.Combine(v.ToString(), "python.exe"))) return true;
                    }
                }
            }
            catch { }
        }
        return false;
    }

    static bool HasNode()
    {
        if (CommandExists("node.exe")) return true;
        string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        return File.Exists(Path.Combine(pf, @"nodejs\node.exe"));
    }

    static bool HasRust()
    {
        if (CommandExists("cargo.exe")) return true;
        string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        return File.Exists(Path.Combine(home, @".cargo\bin\cargo.exe"));
    }

    public static void InstallRuntimes(Action<string> status, Action<string> log)
    {
        string dir = Path.Combine(Path.GetTempPath(), "archsetup_runtime");
        try
        {
            Directory.CreateDirectory(dir);

            if (!HasVCRuntime())
            {
                status("Microsoft Visual C++ 2015-2022");
                string f = Ensure(dir, "vc_redist.x64.exe",
                    "https://aka.ms/vs/17/release/vc_redist.x64.exe", log);
                if (f != null) RunInstaller(f, "/install /quiet /norestart", true, log);
            }

            if (!HasPython())
            {
                status("Python 3.12");
                string f = Ensure(dir, "python-3.12.10-amd64.exe",
                    "https://www.python.org/ftp/python/3.12.10/python-3.12.10-amd64.exe", log);
                if (f != null)
                {
                    string args = IsAdmin()
                        ? "/quiet InstallAllUsers=1 PrependPath=1 Include_test=0"
                        : "/quiet InstallAllUsers=0 PrependPath=1 Include_test=0";
                    RunInstaller(f, args, false, log);
                }
            }

            if (!HasNode())
            {
                status("Node.js 20");
                string f = Ensure(dir, "node-v20.18.1-x64.msi",
                    "https://nodejs.org/dist/v20.18.1/node-v20.18.1-x64.msi", log);
                if (f != null)
                    RunInstaller(Path.Combine(Environment.SystemDirectory, "msiexec.exe"),
                        "/i \"" + f + "\" /qn /norestart", true, log);
            }

            if (!HasRust())
            {
                status("Rust");
                string f = Ensure(dir, "rustup-init.exe", "https://win.rustup.rs/x86_64", log);
                if (f != null)
                    RunInstaller(f, "-y --default-toolchain stable --profile minimal", false, log);
            }
        }
        catch (Exception ex)
        {
            log("runtime stage: " + ex.Message);
        }
        finally
        {
            try
            {
                if (Directory.Exists(dir)) Directory.Delete(dir, true);
            }
            catch (Exception ex)
            {
                log("could not remove the runtime cache: " + ex.Message);
            }
        }
    }

    static string Ensure(string dir, string name, string url, Action<string> log)
    {
        string file = Path.Combine(dir, name);
        try
        {
            if (File.Exists(file) && new FileInfo(file).Length > 1024 * 1024) return file;
            log("downloading " + name);
            using (WebClient client = new WebClient())
            {
                client.Headers.Add("User-Agent", "ArchSetup/1.0");
                client.DownloadFile(url, file);
            }
            return File.Exists(file) ? file : null;
        }
        catch (Exception ex)
        {
            log("download " + name + " failed: " + ex.Message);
            return null;
        }
    }

    static bool RunInstaller(string file, string args, bool elevate, Action<string> log)
    {
        try
        {
            ProcessStartInfo psi = new ProcessStartInfo(file, args);
            psi.WindowStyle = ProcessWindowStyle.Hidden;

            if (elevate && !IsAdmin())
            {
                psi.UseShellExecute = true;
                psi.Verb = "runas";
            }
            else
            {
                psi.UseShellExecute = false;
                psi.CreateNoWindow = true;
                psi.RedirectStandardOutput = true;
                psi.RedirectStandardError = true;
            }

            using (Process p = Process.Start(psi))
            {
                if (!psi.UseShellExecute)
                {
                    string o = p.StandardOutput.ReadToEnd();
                    string e = p.StandardError.ReadToEnd();
                    if (!string.IsNullOrWhiteSpace(o)) log(o.Trim());
                    if (!string.IsNullOrWhiteSpace(e)) log(e.Trim());
                }

                if (!p.WaitForExit(1200000))
                {
                    try { p.Kill(); } catch { }
                    log("timeout: " + Path.GetFileName(file));
                    return false;
                }

                int code = p.ExitCode;
                log(Path.GetFileName(file) + " exit " + code);
                return code == 0 || code == 3010 || code == 1641;
            }
        }
        catch (Exception ex)
        {
            log(Path.GetFileName(file) + ": " + ex.Message);
            return false;
        }
    }

    public static void Log(string message)
    {
        try
        {
            File.AppendAllText(Path.Combine(Path.GetTempPath(), "arch_setup.log"),
                DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss") + "  " + message + Environment.NewLine);
        }
        catch { }
    }
}

internal sealed class SetupForm : Form
{
    public static string AutoDest = null;
    public static string AutoLang = null;
    public static bool AutoRun = false;

    string destination = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "Programs", "Arch-Assistant");
    string lang = "en";
    readonly string payload;
    long payloadBytes;
    bool sizeRequested;

    readonly PictureBox logo = new PictureBox();
    readonly Label heading = new Label();
    readonly Label line = new Label();
    readonly Label lblLang = new Label();
    readonly ComboBox comboLang = new ComboBox();
    readonly Label lblDest = new Label();
    readonly TextBox txtDest = new TextBox();
    readonly Button btnBrowse = new Button();
    readonly Label lblSpace = new Label();
    readonly Label status = new Label();
    readonly ProgressBar bar = new ProgressBar();
    readonly Button btnBack = new Button();
    readonly Button btnNext = new Button();
    readonly Button btnCancel = new Button();
    readonly CheckBox chkLaunch = new CheckBox();

    int step = 0;
    bool working = false;

    Strings S { get { return Lang.Get(lang); } }

    public SetupForm()
    {
        if (AutoDest != null) destination = AutoDest;
        if (AutoLang != null) lang = AutoLang;

        payload = Setup.FindPayload();
        payloadBytes = -1;

        Text = S.Title;
        ClientSize = new Size(500, 360);
        FormBorderStyle = FormBorderStyle.FixedSingle;
        MaximizeBox = false;
        MinimizeBox = false;
        StartPosition = FormStartPosition.CenterScreen;
        BackColor = Color.White;
        ForeColor = Color.FromArgb(32, 32, 36);
        Font = new Font("Segoe UI", 9F);
        AutoScaleMode = AutoScaleMode.None;
        AcceptButton = btnNext;

        Build();
        Step(0);

        if (AutoRun)
        {
            Shown += delegate
            {
                Step(2);
                ThreadPool.QueueUserWorkItem(delegate { RunInstall(); });
            };
        }
        else
        {
            // Measure the payload after the window is visible; scanning 14k
            // files on a slow USB stick must not delay the first page.
            Shown += delegate { RequestPayloadSize(); };
        }
    }

    void RequestPayloadSize()
    {
        if (payloadBytes >= 0 || sizeRequested) return;
        sizeRequested = true;
        ThreadPool.QueueUserWorkItem(delegate
        {
            long bytes = payload != null ? Setup.DirectorySize(payload) : 0;
            try
            {
                BeginInvoke(new Action(delegate
                {
                    payloadBytes = bytes;
                    if (step == 1)
                    {
                        UpdateSpaceLabel();
                        btnNext.Enabled = payload != null;
                    }
                }));
            }
            catch { }
        });
    }

    void Build()
    {
        try
        {
            Stream png = Assembly.GetExecutingAssembly().GetManifestResourceStream("ArchSetup.png");
            if (png != null) logo.Image = Image.FromStream(png);
        }
        catch { }

        try
        {
            Icon ic = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            if (ic != null) Icon = ic;
        }
        catch { }

        logo.SizeMode = PictureBoxSizeMode.Zoom;
        logo.SetBounds(24, 22, 48, 48);
        logo.BackColor = Color.White;

        heading.AutoSize = false;
        heading.SetBounds(24, 86, 452, 28);
        heading.Font = new Font("Segoe UI Semibold", 14F);
        heading.ForeColor = Color.FromArgb(26, 26, 30);
        heading.BackColor = Color.White;

        line.AutoSize = false;
        line.SetBounds(24, 118, 452, 58);
        line.Font = new Font("Segoe UI", 9F);
        line.ForeColor = Color.FromArgb(90, 90, 100);
        line.BackColor = Color.White;

        lblLang.AutoSize = false;
        lblLang.SetBounds(24, 186, 452, 18);
        lblLang.ForeColor = Color.FromArgb(110, 110, 120);
        lblLang.BackColor = Color.White;

        comboLang.SetBounds(24, 206, 300, 24);
        comboLang.DropDownStyle = ComboBoxStyle.DropDownList;
        comboLang.FlatStyle = FlatStyle.System;
        comboLang.BackColor = Color.White;
        foreach (LangOption o in Lang.All) comboLang.Items.Add(o);
        comboLang.SelectedIndexChanged += delegate
        {
            if (comboLang.SelectedItem == null) return;
            lang = ((LangOption)comboLang.SelectedItem).Code;
            ApplyLanguage();
        };

        lblDest.AutoSize = false;
        lblDest.SetBounds(24, 186, 452, 18);
        lblDest.ForeColor = Color.FromArgb(110, 110, 120);
        lblDest.BackColor = Color.White;

        txtDest.SetBounds(24, 206, 350, 24);
        txtDest.BorderStyle = BorderStyle.FixedSingle;
        txtDest.BackColor = Color.White;

        btnBrowse.SetBounds(380, 205, 96, 26);
        btnBrowse.FlatStyle = FlatStyle.System;
        btnBrowse.Click += delegate
        {
            using (FolderBrowserDialog f = new FolderBrowserDialog())
            {
                f.SelectedPath = txtDest.Text;
                if (f.ShowDialog() == DialogResult.OK) txtDest.Text = f.SelectedPath;
            }
        };

        lblSpace.AutoSize = false;
        lblSpace.SetBounds(24, 238, 452, 18);
        lblSpace.ForeColor = Color.FromArgb(130, 130, 140);
        lblSpace.BackColor = Color.White;

        status.AutoSize = false;
        status.SetBounds(24, 186, 452, 22);
        status.ForeColor = Color.FromArgb(90, 90, 100);
        status.BackColor = Color.White;

        bar.SetBounds(24, 214, 452, 16);
        bar.Style = ProgressBarStyle.Continuous;

        chkLaunch.AutoSize = false;
        chkLaunch.SetBounds(24, 190, 452, 24);
        chkLaunch.ForeColor = Color.FromArgb(60, 60, 70);
        chkLaunch.BackColor = Color.White;
        chkLaunch.FlatStyle = FlatStyle.System;
        chkLaunch.Checked = true;

        Panel rule = new Panel();
        rule.SetBounds(0, 300, 500, 1);
        rule.BackColor = Color.FromArgb(224, 224, 228);

        btnBack.SetBounds(24, 312, 80, 27);
        btnCancel.SetBounds(112, 312, 80, 27);
        btnNext.SetBounds(396, 312, 80, 27);
        foreach (Button b in new Button[] { btnBack, btnCancel, btnNext })
        {
            b.FlatStyle = FlatStyle.System;
            b.Height = 27;
        }

        btnBack.Click += delegate
        {
            if (working) return;
            if (step > 0) Step(step - 1);
        };
        btnCancel.Click += delegate
        {
            if (!working) Close();
        };
        btnNext.Click += delegate { Next(); };

        Controls.Add(logo);
        Controls.Add(heading);
        Controls.Add(line);
        Controls.Add(lblLang);
        Controls.Add(comboLang);
        Controls.Add(lblDest);
        Controls.Add(txtDest);
        Controls.Add(btnBrowse);
        Controls.Add(lblSpace);
        Controls.Add(status);
        Controls.Add(bar);
        Controls.Add(chkLaunch);
        Controls.Add(rule);
        Controls.Add(btnBack);
        Controls.Add(btnCancel);
        Controls.Add(btnNext);
    }

    protected override void OnFormClosing(FormClosingEventArgs e)
    {
        if (working)
        {
            e.Cancel = true;
            return;
        }
        base.OnFormClosing(e);
    }

    void SelectLanguage(string code)
    {
        for (int i = 0; i < comboLang.Items.Count; i++)
        {
            LangOption o = (LangOption)comboLang.Items[i];
            if (o.Code == code)
            {
                comboLang.SelectedIndex = i;
                return;
            }
        }
        comboLang.SelectedIndex = 0;
    }

    void Step(int index)
    {
        step = index;

        lblLang.Visible = false;
        comboLang.Visible = false;
        lblDest.Visible = false;
        txtDest.Visible = false;
        btnBrowse.Visible = false;
        lblSpace.Visible = false;
        status.Visible = false;
        bar.Visible = false;
        chkLaunch.Visible = false;
        btnBack.Visible = false;
        btnNext.Visible = true;
        btnCancel.Visible = true;
        btnNext.Enabled = true;

        if (index == 0)
        {
            lblLang.Visible = true;
            comboLang.Visible = true;
            if (comboLang.SelectedIndex < 0) SelectLanguage(lang);
            btnBack.Visible = false;
        }
        else if (index == 1)
        {
            lblDest.Visible = true;
            txtDest.Visible = true;
            btnBrowse.Visible = true;
            lblSpace.Visible = true;
            txtDest.Text = destination;
            btnBack.Visible = true;
            UpdateSpaceLabel();
            btnNext.Enabled = payload != null && payloadBytes >= 0;
            if (payloadBytes < 0) RequestPayloadSize();
        }
        else if (index == 2)
        {
            status.Visible = true;
            bar.Visible = true;
            bar.Style = ProgressBarStyle.Marquee;
            bar.MarqueeAnimationSpeed = 30;
            btnBack.Visible = false;
            btnNext.Visible = false;
            btnCancel.Visible = false;
        }
        else if (index == 3)
        {
            chkLaunch.Visible = true;
            btnBack.Visible = false;
            btnCancel.Visible = false;
        }

        ApplyLanguage();
    }

    void ApplyLanguage()
    {
        Strings s = S;
        Text = s.Title;

        if (step == 0)
        {
            heading.Text = s.Welcome;
            line.Text = s.WelcomeText;
            lblLang.Text = s.Language;
            btnNext.Text = s.Next;
            btnBack.Text = s.Back;
            btnCancel.Text = s.Cancel;
        }
        else if (step == 1)
        {
            heading.Text = s.Location;
            line.Text = s.LocationText;
            lblDest.Text = s.Destination;
            UpdateSpaceLabel();
            btnBrowse.Text = s.Browse;
            btnNext.Text = s.Install;
            btnBack.Text = s.Back;
            btnCancel.Text = s.Cancel;
        }
        else if (step == 2)
        {
            heading.Text = s.Installing;
            line.Text = s.PleaseWait;
            if (string.IsNullOrEmpty(status.Text)) status.Text = s.Preparing;
        }
        else if (step == 3)
        {
            heading.Text = s.Done;
            line.Text = s.DoneText;
            chkLaunch.Text = s.Launch;
            btnNext.Text = s.Finish;
        }
    }

    void UpdateSpaceLabel()
    {
        if (payload == null)
        {
            lblSpace.Text = S.MissingParts;
            lblSpace.Height = 40;
            return;
        }
        if (payloadBytes < 0)
        {
            lblSpace.Text = S.Space + ": ...";
            return;
        }
        double gb = payloadBytes / 1073741824.0;
        lblSpace.Text = S.Space + ": " + gb.ToString("0.00", CultureInfo.InvariantCulture) + " GB";
    }

    void Next()
    {
        if (step == 0)
        {
            if (comboLang.SelectedItem != null)
                lang = ((LangOption)comboLang.SelectedItem).Code;
            Step(1);
            return;
        }

        if (step == 1)
        {
            if (payload == null || payloadBytes < 0) return;
            string d = txtDest.Text.Trim();
            if (d.Length == 0) return;
            try { d = Path.GetFullPath(d); }
            catch { return; }

            if (d.Length <= 3 || !HasSpace(d, payloadBytes + 200L * 1024 * 1024))
            {
                MessageBox.Show(S.NoSpace, S.Title, MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }

            destination = d;
            Step(2);
            ThreadPool.QueueUserWorkItem(delegate { RunInstall(); });
            return;
        }

        if (step == 3)
        {
            if (chkLaunch.Visible && chkLaunch.Checked) LaunchArch();
            Close();
        }
    }

    static bool HasSpace(string path, long needed)
    {
        try
        {
            string root = Path.GetPathRoot(path);
            DriveInfo di = new DriveInfo(root);
            return di.AvailableFreeSpace >= needed;
        }
        catch { return true; }
    }

    void RunInstall()
    {
        working = true;
        Strings s = S;
        try
        {
            Setup.Log("setup start -> " + destination);
            if (payload == null)
            {
                Fail(s.MissingParts);
                return;
            }

            string target = Path.Combine(destination, Setup.AppFolder);
            Directory.CreateDirectory(destination);

            Status(s.Unpacking);
            Setup.CopyTree(payload, target, delegate(int pct, string name)
            {
                SetProgress(pct);
                if (!string.IsNullOrEmpty(name)) Status(s.Unpacking + "  " + name);
            });

            Setup.Log("copy done");

            SetMarquee();
            Setup.InstallRuntimes(delegate(string what) { Status(s.Runtimes + "  " + what); }, Setup.Log);

            Status(s.Configuring);
            SetMarquee();
            string ps = Path.Combine(target, "setup", "Setup-Arch.ps1");
            if (File.Exists(ps)) RunPowerShell(ps, target, "-Quick");
            else Setup.Log("Setup-Arch.ps1 is missing");

            Setup.Log("setup done");
            ShowDone();
        }
        catch (Exception ex)
        {
            Setup.Log("setup FAILED: " + ex);
            Fail(ex.Message);
        }
        finally
        {
            working = false;
        }
    }

    void Status(string text)
    {
        if (InvokeRequired) { BeginInvoke(new Action<string>(Status), text); return; }
        status.Text = text;
    }

    void SetProgress(int pct)
    {
        if (InvokeRequired) { BeginInvoke(new Action<int>(SetProgress), pct); return; }
        if (bar.Style != ProgressBarStyle.Continuous)
        {
            bar.Style = ProgressBarStyle.Continuous;
            bar.MarqueeAnimationSpeed = 0;
        }
        bar.Value = Math.Max(0, Math.Min(100, pct));
    }

    void SetMarquee()
    {
        if (InvokeRequired) { BeginInvoke(new Action(SetMarquee)); return; }
        bar.Style = ProgressBarStyle.Marquee;
        bar.MarqueeAnimationSpeed = 30;
    }

    void ShowDone()
    {
        BeginInvoke(new Action(delegate
        {
            status.Visible = false;
            bar.Visible = false;
            Step(3);
        }));
    }

    void Fail(string message)
    {
        Setup.Log("FAILED: " + message);
        BeginInvoke(new Action(delegate
        {
            Strings s = S;
            Step(3);
            heading.Text = s.Failed;
            line.Text = message;
            line.Height = 90;
            chkLaunch.Visible = false;
            btnNext.Text = s.Finish;
            btnNext.Visible = true;
            btnCancel.Visible = false;
            status.Visible = false;
            bar.Visible = false;
        }));
    }

    void RunPowerShell(string script, string workdir, string args)
    {
        try
        {
            ProcessStartInfo psi = new ProcessStartInfo("powershell.exe",
                "-NoProfile -ExecutionPolicy Bypass -File \"" + script + "\" " + args);
            psi.WorkingDirectory = workdir;
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            psi.RedirectStandardOutput = true;
            psi.RedirectStandardError = true;
            psi.WindowStyle = ProcessWindowStyle.Hidden;

            using (Process p = Process.Start(psi))
            {
                string o = p.StandardOutput.ReadToEnd();
                string e = p.StandardError.ReadToEnd();
                if (!string.IsNullOrWhiteSpace(o)) Setup.Log(o.Trim());
                if (!string.IsNullOrWhiteSpace(e)) Setup.Log(e.Trim());
                if (!p.WaitForExit(300000))
                {
                    try { p.Kill(); } catch { }
                    Setup.Log("Setup-Arch.ps1 timed out");
                }
                else
                {
                    Setup.Log("Setup-Arch.ps1 exit " + p.ExitCode);
                }
            }
        }
        catch (Exception ex)
        {
            Setup.Log("Setup-Arch.ps1 failed: " + ex.Message);
        }
    }

    void Shortcuts(string root)
    {
        try
        {
            string desktop = Environment.GetFolderPath(Environment.SpecialFolder.Desktop);
            string icon = Path.Combine(root, "Arch", "Arch.ico");
            MakeLink(Path.Combine(desktop, "Arch.lnk"),
                     Path.Combine(root, "Arch", "Arch.exe"),
                     Path.Combine(root, "Arch"), icon);
            MakeLink(Path.Combine(desktop, "Nue.lnk"),
                     Path.Combine(root, "Nue", "Nue.exe"),
                     Path.Combine(root, "Nue"), icon);
        }
        catch (Exception ex)
        {
            Setup.Log("shortcuts: " + ex.Message);
        }
    }

    static void MakeLink(string link, string target, string workdir, string icon)
    {
        if (!File.Exists(target)) return;
        Type t = Type.GetTypeFromProgID("WScript.Shell");
        if (t == null) return;
        dynamic sh = Activator.CreateInstance(t);
        dynamic s = sh.CreateShortcut(link);
        s.TargetPath = target;
        s.WorkingDirectory = workdir;
        if (File.Exists(icon)) s.IconLocation = icon + ",0";
        s.Save();
    }

    void LaunchArch()
    {
        try
        {
            string exe = Path.Combine(destination, Setup.AppFolder, "Arch", "Arch.exe");
            if (!File.Exists(exe)) return;
            ProcessStartInfo psi = new ProcessStartInfo(exe);
            psi.WorkingDirectory = Path.GetDirectoryName(exe);
            Process.Start(psi);
        }
        catch (Exception ex)
        {
            Setup.Log("launch: " + ex.Message);
        }
    }
}

internal static class Program
{
    [STAThread]
    private static void Main(string[] args)
    {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);

        string dest = null;
        string lang = null;
        bool run = false;
        bool extractOnly = false;

        foreach (string a in args)
        {
            if (a.StartsWith("--dest=", StringComparison.OrdinalIgnoreCase))
                dest = a.Substring(7).Trim('"');
            else if (a.StartsWith("--lang=", StringComparison.OrdinalIgnoreCase))
                lang = a.Substring(7).Trim('"');
            else if (a.Equals("--run", StringComparison.OrdinalIgnoreCase))
                run = true;
            else if (a.Equals("--extract-only", StringComparison.OrdinalIgnoreCase))
                extractOnly = true;
        }

        if (extractOnly)
        {
            string target = dest ?? Path.Combine(Path.GetTempPath(), "ArchSetupTest");
            try
            {
                string[] parts = Payload.FindParts(Setup.InstallerDir);
                if (parts.Length == 0)
                    throw new Exception("No Arch Setup Data files next to " + Application.ExecutablePath);
                int entries;
                long bytes;
                Payload.Measure(parts, out entries, out bytes);
                Setup.Log("extract-only: " + parts.Length + " parts, " + entries + " files, " + bytes + " bytes -> " + target);
                int last = -1;
                Payload.Extract(parts, target, delegate(int pct, string name)
                {
                    if (pct / 5 != last)
                    {
                        last = pct / 5;
                        Setup.Log("  " + pct + "%  " + name);
                    }
                });
                Setup.Log("extract-only: DONE");
            }
            catch (Exception ex)
            {
                Setup.Log("extract-only FAILED: " + ex);
            }
            return;
        }

        if (dest != null)
        {
            SetupForm.AutoDest = dest;
            SetupForm.AutoRun = run;
        }
        if (lang != null) SetupForm.AutoLang = lang;

        Application.Run(new SetupForm());
    }
}

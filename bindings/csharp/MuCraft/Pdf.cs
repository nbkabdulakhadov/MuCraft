using System.Buffers;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;
using static MuCraft.Native;

namespace MuCraft;

/// <summary>A file that goes into an operation or came out of one.</summary>
public sealed class NamedFile
{
    internal Document? Document { get; }

    /// <summary>A file in memory.</summary>
    public NamedFile(string name, ReadOnlyMemory<byte> data) => (Name, Data) = (name, data);

    private NamedFile(Document d)
    {
        Name = Path.GetFileNameWithoutExtension(d.Name) is { Length: > 0 } n ? n + ".pdf" : "document.pdf";
        if (d.IsPdf)
            Document = d;
        else
            Data = d.ToPdf();
    }

    /// <summary>What it is called.</summary>
    public string Name { get; }

    /// <summary>What is in it.</summary>
    public ReadOnlyMemory<byte> Data { get; }

    /// <summary>Writes it into a folder and returns its path.</summary>
    public string Save(string folder = ".")
    {
        var path = Path.Combine(folder, Path.GetFileName(Name));
        using var f = File.Create(path);
        f.Write(Data.Span);
        return path;
    }

    /// <summary>The file at a path.</summary>
    public static implicit operator NamedFile(string path) => new(Path.GetFileName(path), File.ReadAllBytes(path));

    /// <summary>A document as it is now; one that is not PDF is converted.</summary>
    public static implicit operator NamedFile(Document document) => new(document);
}

/// <summary>
/// An operation on PDF files with its options, by the names of the command
/// line; <see cref="Pdf.Operations"/> lists them all.
/// <code>
/// new Operation("stamp-text") { ["text"] = "DRAFT", ["position"] = "center" }
/// new Operation("sign") { ["certificatePassword"] = "…", Files = { ["certificate"] = "me.p12" } }
/// </code>
/// </summary>
public sealed unsafe class Operation(string name)
{
    private readonly Dictionary<string, JsonNode?> options = [];

    /// <summary>What it is called.</summary>
    public string Name { get; } = name;

    /// <summary>The options that take a file.</summary>
    public Dictionary<string, NamedFile> Files { get; } = [];

    /// <summary>The other options.</summary>
    public JsonNode? this[string option]
    {
        get => options.GetValueOrDefault(option);
        set => options[option] = value;
    }

    internal static FilesHandle Run(IEnumerable<Operation> operations, IEnumerable<NamedFile> files, string? password, IProgress<(int Done, int Total)>? progress, CancellationToken cancel)
    {
        var given = new List<(string Name, NamedFile File)>();
        string Add(NamedFile f)
        {
            // Each file has a name of its own.
            var name = f.Name is { Length: > 0 } n ? n : "file";
            for (var i = 2; given.Exists(g => g.Name == name); i++)
                name = $"{Path.GetFileNameWithoutExtension(f.Name)}-{i}{Path.GetExtension(f.Name)}";
            given.Add((name, f));
            return name;
        }
        foreach (var f in files)
            Add(f);
        var stages = new JsonArray();
        foreach (var o in operations)
        {
            var stage = new JsonObject { ["op"] = o.Name };
            foreach (var (k, v) in o.options)
                stage[k] = v?.DeepClone();
            foreach (var (k, f) in o.Files)
                stage[k] = Add(f);
            stages.Add((JsonNode)stage);
        }

        var native = new FileRef[given.Count];
        var pins = new List<MemoryHandle>();
        var held = new List<SafeHandle>();
        try
        {
            for (var i = 0; i < native.Length; i++)
            {
                var (name, f) = given[i];
                var n = new Memory<byte>(Encoding.UTF8.GetBytes(name + "\0")).Pin();
                pins.Add(n);
                native[i].Name = (byte*)n.Pointer;
                if (f.Document is { } d)
                {
                    // Its own memory, which stays as long as it is held.
                    var h = d.Handle;
                    var ok = false;
                    h.DangerousAddRef(ref ok);
                    held.Add(h);
                    Check(mucraft_doc_data(h, out native[i].Data, out native[i].Len));
                    password ??= d.Password;
                }
                else
                {
                    var p = f.Data.Pin();
                    pins.Add(p);
                    native[i].Data = (byte*)p.Pointer;
                    native[i].Len = (nuint)f.Data.Length;
                }
            }
            return new Watch(progress, cancel).Run(user =>
            {
                fixed (FileRef* p = native)
                {
                    Check(mucraft_run(stages.ToJsonString(), p, (nuint)native.Length, password, Watch.Function, user, out var made));
                    return made;
                }
            });
        }
        finally
        {
            pins.ForEach(p => p.Dispose());
            held.ForEach(h => h.DangerousRelease());
        }
    }
}

/// <summary>Operations on PDF files, and on others, which are converted first.</summary>
public static unsafe class Pdf
{
    /// <summary>All operations with their options: [{name, help, options: [{name, type, required, help}]}].</summary>
    public static JsonArray Operations => Taken(mucraft_operations(out var b), b, s => JsonNode.Parse(s)!.AsArray());

    /// <summary>Takes files through operations, one after the other, and returns what comes out.</summary>
    public static IReadOnlyList<NamedFile> Run(IEnumerable<Operation> operations, IEnumerable<NamedFile> files, string? password = null, IProgress<(int Done, int Total)>? progress = null, CancellationToken cancel = default)
    {
        using var made = Operation.Run(operations, files, password, progress, cancel);
        Check(mucraft_files_count(made, out var n));
        var all = new NamedFile[(int)n];
        for (var i = 0; i < all.Length; i++)
        {
            Check(mucraft_files_get(made, (nuint)i, out var f));
            all[i] = new(Text(f.Name), new ReadOnlySpan<byte>(f.Data, checked((int)f.Len)).ToArray());
        }
        return all;
    }

    /// <summary>Takes files through one operation.</summary>
    public static IReadOnlyList<NamedFile> Run(Operation operation, params NamedFile[] files) => Run([operation], files);

    /// <summary>Documents of any kind, one after the other, as one PDF file.</summary>
    public static byte[] Merge(params NamedFile[] files) => Run(new Operation("merge"), files)[0].Data.ToArray();
}

using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace MuCraft;

/// <summary>The functions of mucraft.h.</summary>
internal static unsafe partial class Native
{
    private const string Library = "mucraft";
    private const uint Abi = 0x0001_0001;

    static Native()
    {
        // For tests, and for programs that keep the library elsewhere.
        if (Environment.GetEnvironmentVariable("MUCRAFT_LIB") is { Length: > 0 } path)
            NativeLibrary.SetDllImportResolver(Assembly.GetExecutingAssembly(), (name, _, _) => name == Library ? NativeLibrary.Load(path) : 0);
        var found = mucraft_abi_version();
        if (found >> 16 != Abi >> 16 || found < Abi)
            throw new DllNotFoundException($"The MuCraft library has version {found:x} of the interface, not {Abi:x}.");
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Buf
    {
        public byte* Data;
        public nuint Len;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct RenderOptions
    {
        public nuint Size;
        public float Zoom;
        public int Rotate, Alpha, Annotations, Overprint;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct PixmapInfo
    {
        public byte* Data;
        public nuint Len, Stride;
        public uint Width, Height, Channels;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct FileRef
    {
        public byte* Name;
        public byte* Data;
        public nuint Len;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct OpenHow
    {
        public nuint Size;
        public nint User;
        public delegate* unmanaged<nint, uint, uint, int> Progress;
        public delegate* unmanaged<nint, byte*, Buf*, int> Load;
    }

    // Each is freed when it is disposed, or when nothing refers to it any
    // more, but never while a call uses it.
    public sealed class DocHandle() : SafeHandleZeroOrMinusOneIsInvalid(true)
    {
        protected override bool ReleaseHandle()
        {
            mucraft_doc_free(handle);
            return true;
        }
    }

    public sealed class PageHandle() : SafeHandleZeroOrMinusOneIsInvalid(true)
    {
        protected override bool ReleaseHandle()
        {
            mucraft_page_free(handle);
            return true;
        }
    }

    public sealed class PixmapHandle() : SafeHandleZeroOrMinusOneIsInvalid(true)
    {
        protected override bool ReleaseHandle()
        {
            mucraft_pixmap_free(handle);
            return true;
        }
    }

    public sealed class FilesHandle() : SafeHandleZeroOrMinusOneIsInvalid(true)
    {
        protected override bool ReleaseHandle()
        {
            mucraft_files_free(handle);
            return true;
        }
    }

    [LibraryImport(Library)] private static partial uint mucraft_abi_version();
    [LibraryImport(Library)] public static partial byte* mucraft_version();
    [LibraryImport(Library)] private static partial byte* mucraft_last_error();
    [LibraryImport(Library)] private static partial void mucraft_buf_free(Buf* buf);
    [LibraryImport(Library)] private static partial int mucraft_buf_set(Buf* buf, byte* data, nuint len);
    [LibraryImport(Library)] private static partial void mucraft_doc_free(nint doc);
    [LibraryImport(Library)] private static partial void mucraft_page_free(nint page);
    [LibraryImport(Library)] private static partial void mucraft_pixmap_free(nint pixmap);
    [LibraryImport(Library)] private static partial void mucraft_files_free(nint files);

    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_open_memory(byte* data, nuint len, string name, string? options, out DocHandle doc);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_open_with(string path, byte* data, nuint len, string options, in OpenHow how, out DocHandle doc);
    [LibraryImport(Library)] public static partial int mucraft_doc_needs_password(DocHandle doc, out int needed);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_authenticate(DocHandle doc, string password);
    [LibraryImport(Library)] public static partial int mucraft_doc_page_count(DocHandle doc, out uint count);
    [LibraryImport(Library)] public static partial int mucraft_doc_format(DocHandle doc, out byte* format);
    [LibraryImport(Library)] public static partial int mucraft_doc_data(DocHandle doc, out byte* data, out nuint len);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_json(DocHandle doc, string what, out Buf json);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_text(DocHandle doc, string? pages, string format, out Buf text);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_doc_convert(DocHandle doc, string? pages, delegate* unmanaged<nint, uint, uint, int> progress, nint user, out Buf pdf);
    [LibraryImport(Library)] public static partial int mucraft_page_open(DocHandle doc, uint index, out PageHandle page);
    [LibraryImport(Library)] public static partial int mucraft_page_size(PageHandle page, out float width, out float height, out int rotation);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_page_text(PageHandle page, string format, out Buf text);
    [LibraryImport(Library)] public static partial int mucraft_page_svg(PageHandle page, out Buf svg);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_page_search(PageHandle page, string text, int ignoreCase, out Buf json);
    [LibraryImport(Library)] public static partial void mucraft_render_options_init(out RenderOptions options);
    [LibraryImport(Library)] public static partial int mucraft_page_render(PageHandle page, in RenderOptions options, out PixmapHandle pixmap);
    [LibraryImport(Library)] public static partial int mucraft_pixmap_info(PixmapHandle pixmap, out PixmapInfo info);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_pixmap_encode(PixmapHandle pixmap, string format, int quality, out Buf file);
    [LibraryImport(Library)] public static partial int mucraft_operations(out Buf json);
    [LibraryImport(Library, StringMarshalling = StringMarshalling.Utf8)] public static partial int mucraft_run(string stages, FileRef* files, nuint count, string? password, delegate* unmanaged<nint, uint, uint, int> progress, nint user, out FilesHandle made);
    [LibraryImport(Library)] public static partial int mucraft_files_count(FilesHandle files, out nuint count);
    [LibraryImport(Library)] public static partial int mucraft_files_get(FilesHandle files, nuint index, out FileRef file);

    /// <summary>Throws what the last call on this thread said.</summary>
    public static void Check(int status)
    {
        if (status == 0)
            return;
        var text = Text(mucraft_last_error());
        throw (MuCraftError)status switch
        {
            MuCraftError.Cancelled => new OperationCanceledException(text),
            MuCraftError.Page => new ArgumentOutOfRangeException(null, text),
            var e => new MuCraftException(e, text),
        };
    }

    public static string Text(byte* s) => Marshal.PtrToStringUTF8((nint)s) ?? "";

    /// <summary>What a function has written, which <paramref name="use"/> sees without a copy.</summary>
    public static T Taken<T>(int status, Buf buf, Reader<T> use)
    {
        Check(status);
        try
        {
            return use(new ReadOnlySpan<byte>(buf.Data, checked((int)buf.Len)));
        }
        finally
        {
            mucraft_buf_free(&buf);
        }
    }

    public delegate T Reader<out T>(ReadOnlySpan<byte> bytes);

    public static string TakenText(int status, Buf buf) => Taken(status, buf, b => Encoding.UTF8.GetString(b));

    public static byte[] TakenBytes(int status, Buf buf) => Taken(status, buf, b => b.ToArray());

    /// <summary>What a function that takes long is to know while it runs.</summary>
    public sealed class Watch(IProgress<(int Done, int Total)>? progress, CancellationToken cancel, Func<string, byte[]?>? load = null)
    {
        private volatile Exception? raised;

        /// <summary>Calls <paramref name="f"/> with a function that reports and says when to stop.</summary>
        public T Run<T>(Func<nint, T> f)
        {
            cancel.ThrowIfCancellationRequested();
            var self = GCHandle.Alloc(this);
            try
            {
                var made = f(GCHandle.ToIntPtr(self));
                if (raised == null)
                    return made;
                (made as IDisposable)?.Dispose();
            }
            catch (OperationCanceledException e)
            {
                if (raised == null)
                    throw new OperationCanceledException(e.Message, cancel);
            }
            finally
            {
                self.Free();
            }
            throw new InvalidOperationException($"The {(load == null ? "progress" : "Load")} function failed.", raised);
        }

        [UnmanagedCallersOnly]
        private static int Heard(nint user, uint done, uint total)
        {
            var w = (Watch)GCHandle.FromIntPtr(user).Target!;
            try
            {
                w.progress?.Report(((int)done, (int)total));
                return w.raised != null || w.cancel.IsCancellationRequested ? 1 : 0;
            }
            catch (Exception e)
            {
                w.raised = e;
                return 1;
            }
        }

        [UnmanagedCallersOnly]
        private static int Asked(nint user, byte* name, Buf* file)
        {
            var w = (Watch)GCHandle.FromIntPtr(user).Target!;
            try
            {
                if (w.raised != null || w.load!(Text(name)) is not { } data)
                    return 0;
                fixed (byte* p = data)
                    return mucraft_buf_set(file, p, (nuint)data.Length) == 0 ? 1 : 0;
            }
            catch (Exception e)
            {
                w.raised = e;
                return 0;
            }
        }

        public static delegate* unmanaged<nint, uint, uint, int> Function => &Heard;

        /// <summary>What a function that opens a document is to know.</summary>
        public OpenHow How(nint user) => new() { Size = (nuint)sizeof(OpenHow), User = user, Progress = &Heard, Load = load == null ? null : &Asked };

        private readonly IProgress<(int, int)>? progress = progress;
        private readonly CancellationToken cancel = cancel;
        private readonly Func<string, byte[]?>? load = load;
    }
}

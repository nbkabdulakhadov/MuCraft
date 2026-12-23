using static MuCraft.Native;

namespace MuCraft;

/// <summary>A page as pixels.</summary>
public sealed unsafe class Pixmap : IDisposable
{
    private readonly PixmapHandle handle;
    private readonly PixmapInfo info;

    internal Pixmap(PixmapHandle handle)
    {
        this.handle = handle;
        Check(mucraft_pixmap_info(handle, out info));
    }

    /// <summary>In pixels.</summary>
    public int Width => (int)info.Width;

    /// <summary>In pixels.</summary>
    public int Height => (int)info.Height;

    /// <summary>Bytes from one row to the next.</summary>
    public int Stride => (int)info.Stride;

    /// <summary>3: RGB; 4: RGBA, colours multiplied by alpha.</summary>
    public int Channels => (int)info.Channels;

    /// <summary>The rows from the top, without a copy: only to be used until the pixmap is disposed, which <c>using</c> takes care of.</summary>
    public ReadOnlySpan<byte> Pixels
    {
        get
        {
            ObjectDisposedException.ThrowIf(handle.IsClosed, this);
            return new(info.Data, checked((int)info.Len));
        }
    }

    /// <summary>The pixels of a row.</summary>
    public ReadOnlySpan<byte> Row(int y) => Pixels.Slice(checked(y * Stride), Width * Channels);

    /// <summary>As a file: png, jpeg, webp, ppm, pgm, pbm or pam.</summary>
    /// <param name="format">The kind of file.</param>
    /// <param name="quality">Of JPEG and WebP, 1 to 100; 0 is as usual.</param>
    public byte[] Encode(string format = "png", int quality = 0) => TakenBytes(mucraft_pixmap_encode(handle, format, quality, out var b), b);

    /// <summary>Writes a file, of the kind that its name says.</summary>
    public void Save(string path, int quality = 0) =>
        File.WriteAllBytes(path, Encode(Path.GetExtension(path) is { Length: > 1 } e ? e[1..] : "png", quality));

    /// <summary>Frees the pixmap.</summary>
    public void Dispose() => handle.Dispose();
}

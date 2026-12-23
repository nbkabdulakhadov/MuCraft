namespace MuCraft;

/// <summary>Kinds of failures.</summary>
public enum MuCraftError
{
    /// <summary>The file is too damaged to be read.</summary>
    Syntax = 1,
    /// <summary>Reading or writing a file failed.</summary>
    Io = 2,
    /// <summary>A password is needed, or the one that was given is wrong.</summary>
    Password = 3,
    /// <summary>A kind of file that is not known, or that cannot do this.</summary>
    Unsupported = 4,
    /// <summary>There is no such page.</summary>
    Page = 5,
    /// <summary>Anything else.</summary>
    Other = 6,
    /// <summary>An argument or an option is wrong.</summary>
    Argument = 7,
    /// <summary>A mistake within the library.</summary>
    Internal = 8,
    /// <summary>The work was cancelled.</summary>
    Cancelled = 9,
}

/// <summary>What MuCraft could not do, in words.</summary>
public sealed class MuCraftException(MuCraftError error, string message) : Exception(message)
{
    /// <summary>What kind of failure it is.</summary>
    public MuCraftError Error { get; } = error;
}

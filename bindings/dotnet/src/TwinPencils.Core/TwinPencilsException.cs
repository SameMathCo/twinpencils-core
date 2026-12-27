namespace TwinPencils.Core;

public sealed class TwinPencilsException : Exception
{
    public const int StatusOk = 0;
    public const int StatusErrNullPointer = 1;
    public const int StatusErrInvalidUtf8 = 2;
    public const int StatusErrInvalidJson = 3;
    public const int StatusErrEngine = 4;
    public const int StatusErrInternalPanic = 5;

    public int Status { get; }

    public TwinPencilsException(int status, string message) : base(message)
    {
        Status = status;
    }
}

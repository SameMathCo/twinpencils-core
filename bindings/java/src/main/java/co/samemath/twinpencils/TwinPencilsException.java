package co.samemath.twinpencils;

/**
 * Structured exception mapped from TwinPencils C ABI status codes (1..=5).
 */
public final class TwinPencilsException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    public static final int STATUS_OK = 0;
    public static final int STATUS_ERR_NULL_POINTER = 1;
    public static final int STATUS_ERR_INVALID_UTF8 = 2;
    public static final int STATUS_ERR_INVALID_JSON = 3;
    public static final int STATUS_ERR_ENGINE = 4;
    public static final int STATUS_ERR_INTERNAL_PANIC = 5;

    private final int status;

    public TwinPencilsException(int status, String message) {
        super(message);
        this.status = status;
    }

    public int status() {
        return status;
    }
}

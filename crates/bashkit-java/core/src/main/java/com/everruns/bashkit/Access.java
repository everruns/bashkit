package com.everruns.bashkit;

/** What an {@link HttpAccess} grant allows. */
public enum Access {
    /** GET and HEAD. */
    READ_ONLY,
    /** Also POST, PUT and PATCH. */
    READ_WRITE,
    /** Every method. */
    FULL
}

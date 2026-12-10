package com.everruns.bashkit;

import static java.nio.charset.StandardCharsets.UTF_8;

import java.io.ByteArrayOutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Locale;

/** Little-endian, length-prefixed encoding shared with {@code wire.rs}; enums go by name. */
final class Wire {

    private Wire() {}

    static final class Writer {
        private final ByteArrayOutputStream out = new ByteArrayOutputStream();

        Writer u8(int v) {
            out.write(v);
            return this;
        }

        Writer u32(int v) {
            out.write(v);
            out.write(v >>> 8);
            out.write(v >>> 16);
            out.write(v >>> 24);
            return this;
        }

        Writer u64(long v) {
            u32((int) v);
            return u32((int) (v >>> 32));
        }

        Writer bytes(byte[] v) {
            u32(v.length);
            out.write(v, 0, v.length);
            return this;
        }

        Writer str(String v) {
            return bytes(v.getBytes(UTF_8));
        }

        Writer bool(boolean v) {
            return u8(v ? 1 : 0);
        }

        Writer optStr(String v) {
            return v == null ? bool(false) : bool(true).str(v);
        }

        Writer name(Enum<?> v) {
            return str(v.name().toLowerCase(Locale.ROOT));
        }

        byte[] toByteArray() {
            return out.toByteArray();
        }
    }

    static final class Reader {
        private final ByteBuffer in;

        Reader(byte[] data) {
            in = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN);
        }

        boolean bool() {
            int v = in.get();
            if (v != 0 && v != 1) {
                throw new IllegalArgumentException("invalid bool " + v);
            }
            return v == 1;
        }

        int u32() {
            return in.getInt();
        }

        long u64() {
            return in.getLong();
        }

        byte[] bytes() {
            byte[] v = new byte[u32()];
            in.get(v);
            return v;
        }

        String str() {
            return new String(bytes(), UTF_8);
        }

        String optStr() {
            return bool() ? str() : null;
        }

        <E extends Enum<E>> E name(Class<E> type) {
            return Enum.valueOf(type, str().toUpperCase(Locale.ROOT));
        }
    }
}

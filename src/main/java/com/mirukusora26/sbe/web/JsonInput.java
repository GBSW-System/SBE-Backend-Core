package com.mirukusora26.sbe.web;

import io.grpc.Status;
import tools.jackson.databind.JsonNode;

/** HTTP 본문의 필수 값을 gRPC에 전달하기 전에 타입과 정수 범위를 검사한다. */
public final class JsonInput {
    private JsonInput() {}

    public static String requireString(JsonNode value) {
        if (value == null || !value.isString()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.stringValue();
    }

    public static long requireLong(JsonNode value) {
        if (value == null || !value.isIntegralNumber() || !value.canConvertToLong()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.longValue();
    }

    public static int requireInt(JsonNode value) {
        if (value == null || !value.isIntegralNumber() || !value.canConvertToInt()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.intValue();
    }

    public static boolean requireBoolean(JsonNode value) {
        if (value == null || !value.isBoolean()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.booleanValue();
    }
}

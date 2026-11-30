package com.mirukusora26.sbe.web;

import io.grpc.Status;
import tools.jackson.databind.JsonNode;

/** HTTP 본문의 필수 값을 gRPC에 전달하기 전에 타입과 정수 범위를 검사한다. */
public final class JsonInput {
    /** 정적 JSON 검증 함수만 사용하도록 인스턴스 생성을 제한한다. */
    private JsonInput() {}

    /**
     * JSON 문자열만 허용하고 형식 오류는 INVALID_ARGUMENT로 전달한다.
     *
     * @param value 검사할 JSON 노드. 필드가 빠지면 null
     * @return 문자열 필드의 원래 값
     * @throws io.grpc.StatusRuntimeException 필드가 없거나 예상 JSON 타입 또는 범위에 맞지 않는 경우
     */
    public static String requireString(JsonNode value) {
        if (value == null || !value.isString()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.stringValue();
    }

    /**
     * 누락·소수·범위 초과를 거부해 64비트 정수 필드를 읽는다.
     *
     * @param value 검사할 JSON 노드. 필드가 빠지면 null
     * @return 검증한 long 값
     * @throws io.grpc.StatusRuntimeException 필드가 없거나 예상 JSON 타입 또는 범위에 맞지 않는 경우
     */
    public static long requireLong(JsonNode value) {
        if (value == null || !value.isIntegralNumber() || !value.canConvertToLong()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.longValue();
    }

    /**
     * 누락·소수·범위 초과를 거부해 32비트 정수 필드를 읽는다.
     *
     * @param value 검사할 JSON 노드. 필드가 빠지면 null
     * @return 검증한 int 값
     * @throws io.grpc.StatusRuntimeException 필드가 없거나 예상 JSON 타입 또는 범위에 맞지 않는 경우
     */
    public static int requireInt(JsonNode value) {
        if (value == null || !value.isIntegralNumber() || !value.canConvertToInt()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.intValue();
    }

    /**
     * 참과 거짓의 JSON 리터럴만 허용한다.
     *
     * @param value 검사할 JSON 노드. 필드가 빠지면 null
     * @return 검증한 논리값
     * @throws io.grpc.StatusRuntimeException 필드가 없거나 예상 JSON 타입 또는 범위에 맞지 않는 경우
     */
    public static boolean requireBoolean(JsonNode value) {
        if (value == null || !value.isBoolean()) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return value.booleanValue();
    }
}

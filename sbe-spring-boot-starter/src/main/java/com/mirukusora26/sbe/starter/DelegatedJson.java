package com.mirukusora26.sbe.starter;

import java.io.IOException;
import java.io.InputStream;
import org.springframework.http.HttpStatus;
import org.springframework.web.server.ResponseStatusException;
import tools.jackson.core.JacksonException;
import tools.jackson.databind.DeserializationFeature;
import tools.jackson.databind.ObjectMapper;

/** 위임 권한 확인 후 서블릿 본문에서 실제로 읽은 바이트 수를 제한하고 JSON 한 건을 변환한다. */
public final class DelegatedJson {
    private static final int MAX_BYTES = 16 * 1024;
    private DelegatedJson() {}

    public static <T> T read(ObjectMapper mapper, InputStream input, Class<T> type) throws IOException {
        byte[] bytes = input.readNBytes(MAX_BYTES + 1);
        if (bytes.length > MAX_BYTES) {
            throw new ResponseStatusException(HttpStatus.CONTENT_TOO_LARGE, "요청 본문이 너무 큽니다.");
        }
        try {
            T value = mapper.readerFor(type).with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS).readValue(bytes);
            if (value != null) return value;
        } catch (JacksonException ignored) {
            // 파싱 예외에는 원본 데이터가 포함될 수 있다.
        }
        throw new ResponseStatusException(HttpStatus.BAD_REQUEST, "유효한 JSON 객체가 필요합니다.");
    }
}

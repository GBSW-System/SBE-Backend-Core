package com.mirukusora26.sbe.starter;

import java.util.Optional;
import java.util.regex.Pattern;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.web.client.RestClient;
import org.springframework.web.client.RestClientException;
import org.springframework.web.server.ResponseStatusException;

/** 사용자 위임과 서비스 계정으로 코어의 AI 세션 및 응답 생성 API를 호출한다. */
public final class CoreAiClient {
    private static final String CHAT = "/service-account/ai/sessions";
    private static final String SESSION = CHAT + "/{externalId}";
    public static final String REQUEST_ID_HEADER = "X-Request-ID";
    private static final String SCOPE_HEADER = "X-SBE-Delegation-Scope";
    private static final String DELEGATION_HEADER = "X-SBE-Delegation-Token";
    private static final Pattern BEARER = Pattern.compile("Bearer sbe_dlg_[A-Za-z0-9_-]{43}");

    private final Optional<CoreApiClient> core;

    CoreAiClient(Optional<CoreApiClient> core) {
        this.core = core;
    }

    /** 서비스가 사용자를 위해 열었던 세션을 외부 ID 역순으로 조회한다. */
    public ResponseEntity<byte[]> list(String authorization, String scope, Long beforeId, Integer limit) {
        return exchange(connection(authorization).http().get().uri(uri -> uri.path(CHAT)
                .queryParamIfPresent("beforeId", Optional.ofNullable(beforeId))
                .queryParamIfPresent("limit", Optional.ofNullable(limit)).build()), authorization, scope);
    }

    /** 해당 외부 ID의 세션을 열고 처음 요청된 경우 생성한다. */
    public ResponseEntity<byte[]> open(String authorization, String scope, long externalId,
                                       String collectionTitle, String title) {
        return exchange(connection(authorization).http().post().uri(SESSION, externalId)
                .contentType(MediaType.APPLICATION_JSON).body(new SessionInput(collectionTitle, title)), authorization, scope);
    }

    /** 사용자의 세션 기록을 조회한다. */
    public ResponseEntity<byte[]> messages(String authorization, String scope, long externalId, Long beforeId, Long afterId,
                                          Integer limit) {
        return exchange(connection(authorization).http().get().uri(uri -> uri.path(SESSION + "/messages")
                .queryParamIfPresent("beforeId", Optional.ofNullable(beforeId))
                .queryParamIfPresent("afterId", Optional.ofNullable(afterId))
                .queryParamIfPresent("limit", Optional.ofNullable(limit)).build(externalId)), authorization, scope);
    }

    /** 질문과 외부 처리 동의를 코어에 전달하고 저장된 대화를 받는다. */
    public ResponseEntity<byte[]> turn(String authorization, String scope, long externalId, String content,
                                      Boolean allowExternalProcessing, String context, String instructions) {
        return exchange(connection(authorization).chatTurns().post().uri(SESSION + "/ai-turns", externalId)
                .contentType(MediaType.APPLICATION_JSON)
                .body(new Turn(content, allowExternalProcessing, context, instructions)), authorization, scope);
    }

    /** 세션을 사용하지 않고 한 번의 응답을 생성한다. */
    public ResponseEntity<byte[]> complete(String authorization, String scope, String prompt,
                                           String instructions, boolean allowExternalProcessing) {
        return exchange(connection(authorization).chatTurns().post().uri("/service-account/ai/completions")
                .contentType(MediaType.APPLICATION_JSON).body(new CompletionInput(prompt, instructions,
                        allowExternalProcessing)), authorization, scope);
    }

    private CoreApiClient connection(String authorization) {
        if (authorization == null || !BEARER.matcher(authorization).matches()) {
            throw new ResponseStatusException(HttpStatus.UNAUTHORIZED, "사용자 위임 토큰이 필요합니다.");
        }
        return core.orElseThrow(() -> new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE,
                "코어 연결 설정을 확인하세요."));
    }

    private static ResponseEntity<byte[]> exchange(RestClient.RequestHeadersSpec<?> request, String authorization, String scope) {
        try {
            return request.header(DELEGATION_HEADER, authorization).header(SCOPE_HEADER, scope).accept(MediaType.APPLICATION_JSON)
                    .exchange((outbound, response) -> {
                        var status = response.getStatusCode();
                        if (status.is3xxRedirection()) {
                            throw new ResponseStatusException(HttpStatus.BAD_GATEWAY, "코어 채팅 응답이 올바르지 않습니다.");
                        }
                        var result = ResponseEntity.status(status).cacheControl(CacheControl.noStore());
                        String requestId = response.getHeaders().getFirst(REQUEST_ID_HEADER);
                        if (requestId != null) result.header(REQUEST_ID_HEADER, requestId);
                        var contentType = response.getHeaders().getContentType();
                        if (contentType == null) {
                            return result.build();
                        }
                        if (!MediaType.APPLICATION_JSON.isCompatibleWith(contentType)
                                && !MediaType.APPLICATION_PROBLEM_JSON.isCompatibleWith(contentType)) {
                            throw new ResponseStatusException(HttpStatus.BAD_GATEWAY, "코어 채팅 응답이 올바르지 않습니다.");
                        }
                        return result.contentType(contentType).body(response.bodyTo(byte[].class));
                    });
        } catch (RestClientException e) {
            throw new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE, "코어 채팅 서비스를 사용할 수 없습니다.");
        }
    }

    private record Turn(String content, Boolean allowExternalProcessing, String context, String instructions) {
        @Override public String toString() { return "Turn[redacted]"; }
    }

    private record SessionInput(String collectionTitle, String title) {}

    private record CompletionInput(String prompt, String instructions, boolean allowExternalProcessing) {
        @Override public String toString() { return "CompletionInput[redacted]"; }
    }
}

package com.mirukusora26.sbe.starter;

import java.util.Optional;
import org.springframework.http.MediaType;
import org.springframework.web.client.RestClientException;

/** 서비스 계정으로 코어 알림함에 등록된 유형의 개인 알림을 보낸다. */
public final class CoreNotificationsClient {
    private final Optional<CoreApiClient> core;

    CoreNotificationsClient(Optional<CoreApiClient> core) {
        this.core = core;
    }

    public boolean isConfigured() {
        return core.isPresent();
    }

    /**
     * 알림 내용을 코어 정책으로 결정하고 같은 키의 재시도를 한 알림으로 합친다.
     *
     * @return 코어가 알림을 저장했거나 같은 요청의 기존 알림을 확인했으면 true
     */
    public boolean send(long recipientUserId, String typeCode, String resourceId, String idempotencyKey) {
        var client = core.orElseThrow(() -> new IllegalStateException("코어 서비스 계정이 필요합니다."));
        try {
            return client.http().post().uri("/service-account/notifications")
                    .contentType(MediaType.APPLICATION_JSON)
                    .body(new Notification(recipientUserId, typeCode, resourceId, idempotencyKey))
                    .exchange((request, response) -> response.getStatusCode().is2xxSuccessful());
        } catch (RestClientException ignored) {
            // 호출자는 전송 실패를 저장하고 재시도한다.
            return false;
        }
    }

    private record Notification(long recipientUserId, String typeCode, String resourceId, String idempotencyKey) {}
}

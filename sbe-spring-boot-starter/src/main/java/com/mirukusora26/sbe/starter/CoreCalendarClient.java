package com.mirukusora26.sbe.starter;

import com.fasterxml.jackson.annotation.JsonInclude;
import java.util.List;
import java.util.Optional;
import java.util.regex.Pattern;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.web.client.ResourceAccessException;
import org.springframework.web.client.RestClient;
import org.springframework.web.client.RestClientException;
import org.springframework.web.server.ResponseStatusException;

/** 서비스 계정이 자기 서비스의 승인된 학급 일정을 관리하도록 코어와 통신한다. */
public final class CoreCalendarClient {
    private static final String EVENTS = "/service-account/calendar/events";
    private static final Pattern ORIGINAL_ID = Pattern.compile("[A-Za-z0-9][A-Za-z0-9._:-]{0,127}");
    private final Optional<CoreApiClient> core;

    CoreCalendarClient(Optional<CoreApiClient> core) {
        this.core = core;
    }

    public boolean isConfigured() {
        return core.isPresent();
    }

    /** 등록·수정할 학급 일정. 시각은 Unix 초이며 description은 생략할 수 있다. */
    public record ClassEvent(long classId, String title, String description,
                             long startAtUnixSeconds, long endAtUnixSeconds, boolean cancelled) {
        public ClassEvent {
            if (classId < 1 || title == null || title.isBlank() || startAtUnixSeconds >= endAtUnixSeconds) {
                throw new IllegalArgumentException("일정의 학급, 제목, 시작·종료 시각을 확인하세요.");
            }
        }

        @Override public String toString() {
            return "ClassEvent[classId=" + classId + "]";
        }
    }

    /** 코어에 저장된 일정 한 버전이다. 시각은 Unix 초다. */
    public record Event(long id, long revision, Long sourceServiceId, String title, String description,
                        long startAtUnixSeconds, long endAtUnixSeconds, String audience, Long classId,
                        Long userId, boolean cancelled, long changedAtUnixSeconds) {
        @Override public String toString() {
            return "Event[id=" + id + ", revision=" + revision + "]";
        }
    }

    public record EventPage(List<Event> items, Long nextBeforeId) {
        public EventPage {
            items = List.copyOf(items);
        }
    }

    public record RevisionPage(List<Event> items, Long nextBeforeRevision) {
        public RevisionPage {
            items = List.copyOf(items);
        }
    }

    @JsonInclude(JsonInclude.Include.NON_NULL)
    private record Save(Long expectedRevision, String title, String description, long startAtUnixSeconds,
                        long endAtUnixSeconds, String audience, long classId, Boolean cancelled,
                        String originalEventId) {
        @Override public String toString() {
            return "CalendarSave[redacted]";
        }
    }

    /**
     * 학급 일정을 만든다. 서브 백엔드의 원본 일정 ID를 재시도마다 같은 값으로 전달하면,
     * 코어는 같은 입력에 대해 최초 저장 버전을 반환하고 다른 입력에는 HTTP 409를 반환한다.
     * originalEventId를 생략하려면 null을 사용한다.
     */
    public Event create(String originalEventId, ClassEvent event) {
        if (originalEventId != null && !ORIGINAL_ID.matcher(originalEventId).matches()) {
            throw new IllegalArgumentException("원본 일정 ID는 영문자, 숫자, 점, 밑줄, 콜론, 하이픈으로 입력하세요.");
        }
        if (event.cancelled()) {
            throw new IllegalArgumentException("취소는 기존 일정의 수정으로 요청하세요.");
        }
        return call(http().post().uri(EVENTS).contentType(MediaType.APPLICATION_JSON)
                .body(save(event, null, originalEventId)), HttpStatus.CREATED, Event.class);
    }

    /** 일정을 수정하거나 취소한다. 조회한 리비전과 현재 리비전이 다르면 HTTP 409가 반환된다. */
    public Event update(long id, long expectedRevision, ClassEvent event) {
        if (id < 1 || expectedRevision < 1) {
            throw new IllegalArgumentException("수정할 일정 ID와 현재 리비전을 확인하세요.");
        }
        return call(http().put().uri(EVENTS + "/{id}", id).contentType(MediaType.APPLICATION_JSON)
                .body(save(event, expectedRevision, null)), HttpStatus.OK, Event.class);
    }

    /** 요청 기간과 겹치는 서비스 일정을 조회한다. 첫 페이지에는 beforeId를 null로 둔다. */
    public EventPage list(long fromUnixSeconds, long untilUnixSeconds, Long beforeId) {
        return call(http().get().uri(uri -> uri.path(EVENTS)
                        .queryParam("fromUnixSeconds", fromUnixSeconds)
                        .queryParam("untilUnixSeconds", untilUnixSeconds)
                        .queryParamIfPresent("beforeId", Optional.ofNullable(beforeId)).build()),
                HttpStatus.OK, EventPage.class);
    }

    /** 최신 버전부터 이전 리비전을 조회한다. 첫 페이지에는 beforeRevision을 null로 둔다. */
    public RevisionPage revisions(long id, Long beforeRevision) {
        return call(http().get().uri(uri -> uri.path(EVENTS + "/{id}/revisions")
                        .queryParamIfPresent("beforeRevision", Optional.ofNullable(beforeRevision)).build(id)),
                HttpStatus.OK, RevisionPage.class);
    }

    private static Save save(ClassEvent event, Long expectedRevision, String originalEventId) {
        return new Save(expectedRevision, event.title(), event.description(), event.startAtUnixSeconds(),
                event.endAtUnixSeconds(), "CLASS", event.classId(),
                expectedRevision == null ? null : event.cancelled(), originalEventId);
    }

    private RestClient http() {
        return core.orElseThrow(() -> new ResponseStatusException(
                HttpStatus.SERVICE_UNAVAILABLE, "코어 서비스 계정이 필요합니다.")).http();
    }

    private static <T> T call(RestClient.RequestHeadersSpec<?> request, HttpStatus expected, Class<T> type) {
        try {
            return request.accept(MediaType.APPLICATION_JSON).exchange((sent, response) -> {
                var status = response.getStatusCode();
                if (status.is4xxClientError() || status.value() == 503 || status.value() == 504) {
                    throw new ResponseStatusException(status, "코어 일정 요청을 처리하지 못했습니다.");
                }
                if (status.value() != expected.value()) {
                    throw invalidResponse();
                }
                T body = response.bodyTo(type);
                if (body == null) throw invalidResponse();
                return body;
            });
        } catch (ResourceAccessException ignored) {
            throw new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE, "코어 일정 서비스에 연결할 수 없습니다.");
        } catch (RestClientException ignored) {
            throw invalidResponse();
        }
    }

    private static ResponseStatusException invalidResponse() {
        return new ResponseStatusException(HttpStatus.BAD_GATEWAY, "코어 일정 응답이 올바르지 않습니다.");
    }
}

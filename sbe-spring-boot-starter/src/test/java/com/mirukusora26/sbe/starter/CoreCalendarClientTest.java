package com.mirukusora26.sbe.starter;

import com.mirukusora26.sbe.starter.CoreCalendarClient.ClassEvent;
import java.io.IOException;
import java.util.Optional;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.test.json.JsonCompareMode;
import org.springframework.test.web.client.MockRestServiceServer;
import org.springframework.web.client.RestClient;
import org.springframework.web.server.ResponseStatusException;

import static org.assertj.core.api.Assertions.assertThat;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.content;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.header;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.method;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.requestTo;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withException;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withStatus;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withSuccess;

class CoreCalendarClientTest {
    private static final String BASE = "https://core.example.test/api/sbe";
    private static final String EVENTS = BASE + "/service-account/calendar/events";
    private static final ClassEvent INPUT = new ClassEvent(42, "시험", null, 100, 200, false);
    private static final String ENTRY = """
            {"id":91,"revision":1,"sourceServiceId":9,"title":"시험","description":"",
             "startAtUnixSeconds":100,"endAtUnixSeconds":200,"audience":"CLASS","classId":42,
             "userId":null,"cancelled":false,"changedAtUnixSeconds":99}
            """;

    private final CoreApiClient core = mock(CoreApiClient.class);
    private final CoreCalendarClient client = new CoreCalendarClient(Optional.of(core));
    private MockRestServiceServer server;

    @BeforeEach
    void setUp() {
        var builder = RestClient.builder().baseUrl(BASE)
                .defaultHeader(HttpHeaders.AUTHORIZATION, "Bearer fixture");
        server = MockRestServiceServer.bindTo(builder).build();
        when(core.http()).thenReturn(builder.build());
    }

    @Test
    void postsOriginalIdWithServiceCredentialAndAcceptsAnIdenticalReplay() {
        for (int attempt = 0; attempt < 2; attempt++) {
            server.expect(requestTo(EVENTS)).andExpect(method(HttpMethod.POST))
                    .andExpect(header(HttpHeaders.AUTHORIZATION, "Bearer fixture"))
                    .andExpect(content().json("""
                            {"classId":42,"title":"시험","startAtUnixSeconds":100,"endAtUnixSeconds":200,
                             "audience":"CLASS","originalEventId":"fixture:event-91"}
                            """, JsonCompareMode.STRICT))
                    .andRespond(withStatus(HttpStatus.CREATED).contentType(MediaType.APPLICATION_JSON).body(ENTRY));
        }
        var created = client.create("fixture:event-91", INPUT);
        assertThat(created.id()).isEqualTo(91);
        assertThat(created.revision()).isEqualTo(1);
        assertThat(client.create("fixture:event-91", INPUT)).isEqualTo(created);
        server.verify();
    }

    @Test
    void sendsRevisionAndCancellationOnlyOnTheUpdate() {
        server.expect(requestTo(EVENTS + "/91")).andExpect(method(HttpMethod.PUT))
                .andExpect(content().json("""
                        {"classId":42,"title":"시험","description":"다음 주로 이동","startAtUnixSeconds":100,
                         "endAtUnixSeconds":200,"audience":"CLASS","expectedRevision":1,"cancelled":true}
                        """, JsonCompareMode.STRICT))
                .andRespond(withSuccess(ENTRY.replace("\"revision\":1", "\"revision\":2")
                        .replace("\"cancelled\":false", "\"cancelled\":true"), MediaType.APPLICATION_JSON));
        var updated = client.update(91, 1, new ClassEvent(42, "시험", "다음 주로 이동", 100, 200, true));
        assertThat(updated.revision()).isEqualTo(2);
        assertThat(updated.cancelled()).isTrue();
        server.verify();
    }

    @Test
    void scopesListAndRevisionQueriesToTheServiceAndDecodesPageCursors() {
        server.expect(requestTo(EVENTS + "?fromUnixSeconds=50&untilUnixSeconds=300&beforeId=100"))
                .andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("{\"items\":[" + ENTRY + "],\"nextBeforeId\":91}", MediaType.APPLICATION_JSON));
        server.expect(requestTo(EVENTS + "/91/revisions?beforeRevision=3")).andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("{\"items\":[" + ENTRY + "],\"nextBeforeRevision\":1}", MediaType.APPLICATION_JSON));
        server.expect(requestTo(EVENTS + "/91/revisions")).andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("{\"items\":[]}", MediaType.APPLICATION_JSON));

        var page = client.list(50, 300, 100L);
        assertThat(page.items()).extracting(CoreCalendarClient.Event::id).containsExactly(91L);
        assertThat(page.nextBeforeId()).isEqualTo(91L);
        assertThat(client.revisions(91, 3L).nextBeforeRevision()).isEqualTo(1L);
        assertThat(client.revisions(91, null).nextBeforeRevision()).isNull();
        server.verify();
    }

    @Test
    void preservesConflictStatusWithoutLeakingTheUpstreamResponse() {
        server.expect(requestTo(EVENTS)).andExpect(method(HttpMethod.POST))
                .andRespond(withStatus(HttpStatus.CONFLICT).body("{\"message\":\"internal fixture\"}"));
        var error = assertThrows(ResponseStatusException.class, () -> client.create("fixture:event-91", INPUT));
        assertThat(error.getStatusCode()).isEqualTo(HttpStatus.CONFLICT);
        assertThat(error.getMessage()).doesNotContain("internal fixture");
        server.verify();
    }

    @Test
    void reportsUnavailableTransportAndInvalidResponsesSeparately() {
        var url = EVENTS + "?fromUnixSeconds=50&untilUnixSeconds=300";
        server.expect(requestTo(url)).andRespond(withException(new IOException("transport fixture")));
        server.expect(requestTo(url)).andRespond(withSuccess("{}", MediaType.APPLICATION_JSON));
        var transportError = assertThrows(ResponseStatusException.class, () -> client.list(50, 300, null));
        assertThat(transportError.getStatusCode()).isEqualTo(HttpStatus.SERVICE_UNAVAILABLE);
        assertThat(transportError.getMessage()).doesNotContain("transport fixture");
        var badResponse = assertThrows(ResponseStatusException.class, () -> client.list(50, 300, null));
        assertThat(badResponse.getStatusCode()).isEqualTo(HttpStatus.BAD_GATEWAY);
        server.verify();
    }

    @Test
    void rejectsInvalidOriginalIdAndUnconfiguredConnection() {
        assertThrows(IllegalArgumentException.class, () -> client.create("/invalid-id", INPUT));
        verifyNoInteractions(core);
        var unconfigured = new CoreCalendarClient(Optional.empty());
        assertThat(unconfigured.isConfigured()).isFalse();
        var error = assertThrows(ResponseStatusException.class, () -> unconfigured.create(null, INPUT));
        assertThat(error.getStatusCode()).isEqualTo(HttpStatus.SERVICE_UNAVAILABLE);
    }
}

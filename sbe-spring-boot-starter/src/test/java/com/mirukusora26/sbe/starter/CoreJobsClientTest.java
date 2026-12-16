package com.mirukusora26.sbe.starter;

import java.time.Instant;
import java.util.UUID;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.test.web.client.MockRestServiceServer;
import org.springframework.web.client.RestClient;
import org.springframework.web.client.RestClientException;
import org.springframework.web.client.RestClientResponseException;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.content;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.header;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.method;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.requestTo;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withStatus;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withSuccess;

class CoreJobsClientTest {
    private static final String BASE = "https://localhost/api/sbe";
    private static final String JOBS = BASE + "/service-account/jobs";
    private static final String LEASE = "b2676c90-23d8-4732-8203-f53f4a3c5879";

    private final CoreApiClient core = mock(CoreApiClient.class);
    private final CoreJobsClient client = new CoreJobsClient(core);
    private MockRestServiceServer server;

    @BeforeEach
    void bindTransport() {
        var builder = RestClient.builder().baseUrl(BASE).defaultHeader(HttpHeaders.AUTHORIZATION, "Bearer service");
        server = MockRestServiceServer.bindTo(builder).build();
        when(core.http()).thenReturn(builder.build());
    }

    @Test
    void schedulesWithStableIdempotencyKeyAndCancelsById() {
        server.expect(requestTo(JOBS)).andExpect(method(HttpMethod.POST))
                .andExpect(header(HttpHeaders.AUTHORIZATION, "Bearer service"))
                .andExpect(content().json("""
                        {"taskKey":"meals:sync","runAtUnixSeconds":1800000000,"idempotencyKey":"sync.2026-12-03"}
                        """))
                .andRespond(withSuccess("{\"jobId\":17}", MediaType.APPLICATION_JSON));
        server.expect(requestTo(JOBS + "/17")).andExpect(method(HttpMethod.DELETE))
                .andRespond(withStatus(HttpStatus.NO_CONTENT));

        assertThat(client.schedule("meals:sync", Instant.ofEpochSecond(1_800_000_000), "sync.2026-12-03"))
                .isEqualTo(17);
        client.cancel(17);
        server.verify();
    }

    @Test
    void claimsAndReportsUsingTheIssuedLeaseWithoutLoggingIt() {
        server.expect(requestTo(JOBS + "/claim")).andExpect(method(HttpMethod.POST))
                .andExpect(header(HttpHeaders.AUTHORIZATION, "Bearer service"))
                .andExpect(content().string(""))
                .andRespond(withSuccess("""
                        {"jobId":17,"eventId":null,"eventType":"service.task","eventVersion":1,
                         "payload":{"taskKey":"meals:sync"},"attempt":1,"leaseToken":"%s",
                         "leaseUntilUnixSeconds":1800000030}
                        """.formatted(LEASE), MediaType.APPLICATION_JSON));
        server.expect(requestTo(JOBS + "/17/ack")).andExpect(method(HttpMethod.POST))
                .andExpect(content().json("{\"leaseToken\":\"" + LEASE + "\"}"))
                .andRespond(withStatus(HttpStatus.NO_CONTENT));
        server.expect(requestTo(JOBS + "/claim")).andExpect(method(HttpMethod.POST))
                .andRespond(withStatus(HttpStatus.NO_CONTENT));

        var claim = client.claim().orElseThrow();
        assertThat(claim.jobId()).isEqualTo(17);
        assertThat(claim.leaseToken()).isEqualTo(UUID.fromString(LEASE));
        assertThat(claim.eventId()).isNull();
        assertThat(claim.payload()).containsEntry("taskKey", "meals:sync");
        assertThat(claim.toString()).doesNotContain(LEASE, "meals:sync");
        client.ack(claim);
        assertThat(client.claim()).isEmpty();
        server.verify();
    }

    @Test
    void surfacesRejectedLeaseAndDoesNotRetryOrTreatRedirectAsSuccess() {
        var claim = new CoreJobsClient.Claim(17, null, "service.task", 1, java.util.Map.of(),
                2, UUID.fromString(LEASE), 1_800_000_030);
        server.expect(requestTo(JOBS + "/17/nack")).andExpect(method(HttpMethod.POST))
                .andExpect(content().json("{\"leaseToken\":\"" + LEASE + "\"}"))
                .andRespond(withStatus(HttpStatus.CONFLICT));
        server.expect(requestTo(JOBS + "/17/ack")).andExpect(method(HttpMethod.POST))
                .andRespond(withStatus(HttpStatus.FOUND).header(HttpHeaders.LOCATION, "https://other.invalid"));

        assertThatThrownBy(() -> client.nack(claim))
                .isInstanceOfSatisfying(RestClientResponseException.class,
                        error -> assertThat(error.getStatusCode()).isEqualTo(HttpStatus.CONFLICT));
        assertThatThrownBy(() -> client.ack(claim)).isInstanceOf(RestClientException.class);
        server.verify();
    }

    @Test
    void readsTypedStatusJobsAndAttemptPages() {
        server.expect(requestTo(JOBS + "/17")).andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("""
                        {"jobId":17,"status":"RUNNING","attempts":2,"maxAttempts":5,
                         "availableAtUnixSeconds":1800000000}
                        """, MediaType.APPLICATION_JSON));
        server.expect(requestTo(JOBS + "?status=RUNNING&beforeId=25")).andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("""
                        {"items":[{"id":17,"type":"service.task","status":"RUNNING","attempts":2,
                                   "maxAttempts":5,"availableAt":1800000000,"errorCode":null}],"nextBeforeId":17}
                        """, MediaType.APPLICATION_JSON));
        server.expect(requestTo(JOBS + "/17/attempts?beforeId=70")).andExpect(method(HttpMethod.GET))
                .andRespond(withSuccess("""
                        {"items":[{"id":67,"number":2,"status":"RUNNING","startedAt":1800000001,
                                   "finishedAt":null,"errorCode":null}],"nextBeforeId":null}
                        """, MediaType.APPLICATION_JSON));

        assertThat(client.status(17)).isEqualTo(new CoreJobsClient.JobState(17, "RUNNING", 2, 5, 1_800_000_000));
        var jobs = client.list("RUNNING", 25L);
        assertThat(jobs.nextBeforeId()).isEqualTo(17L);
        assertThat(jobs.items()).singleElement()
                .isEqualTo(new CoreJobsClient.JobSummary(17, "service.task", "RUNNING", 2, 5, 1_800_000_000, null));
        var attempts = client.attempts(17, 70L);
        assertThat(attempts.nextBeforeId()).isNull();
        assertThat(attempts.items()).singleElement()
                .isEqualTo(new CoreJobsClient.Attempt(67, 2, "RUNNING", 1_800_000_001, null, null));
        server.verify();
    }
}

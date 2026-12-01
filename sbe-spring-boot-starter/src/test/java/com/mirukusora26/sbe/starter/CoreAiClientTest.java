package com.mirukusora26.sbe.starter;

import java.nio.charset.StandardCharsets;
import java.util.Optional;
import org.junit.jupiter.api.Test;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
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
import static org.springframework.test.web.client.response.MockRestResponseCreators.withStatus;
import static org.springframework.test.web.client.response.MockRestResponseCreators.withSuccess;

class CoreAiClientTest {
    private static final String BASE = "https://localhost/api/sbe";
    private static final String AI = BASE + "/service-account/ai";
    private static final String SESSIONS = AI + "/sessions";
    private static final String SCOPE = "workspace.self";
    private static final String DELEGATION = "Bearer sbe_dlg_" + "d".repeat(43);
    private final CoreApiClient core = mock(CoreApiClient.class);
    private final CoreAiClient client = new CoreAiClient(Optional.of(core));

    @Test
    void listsMessagesWithBothCredentialsAndKeepsOnlyTheTraceHeader() {
        var builder = RestClient.builder().baseUrl(BASE).defaultHeader(HttpHeaders.AUTHORIZATION, "Bearer service");
        var server = MockRestServiceServer.bindTo(builder).build();
        when(core.http()).thenReturn(builder.build());
        server.expect(requestTo(SESSIONS + "/42/messages?afterId=9&limit=2")).andExpect(method(HttpMethod.GET))
                .andExpect(header(HttpHeaders.AUTHORIZATION, "Bearer service"))
                .andExpect(header("X-SBE-Delegation-Token", DELEGATION))
                .andExpect(header("X-SBE-Delegation-Scope", SCOPE))
                .andRespond(withStatus(HttpStatus.NOT_FOUND).contentType(MediaType.APPLICATION_JSON)
                        .header(CoreAiClient.REQUEST_ID_HEADER, "test-trace-id")
                        .header(HttpHeaders.SET_COOKIE, "never-forward").body("{\"code\":\"CHAT_NOT_FOUND\"}"));
        var result = client.messages(DELEGATION, SCOPE, 42, null, 9L, 2);
        assertThat(result.getStatusCode()).isEqualTo(HttpStatus.NOT_FOUND);
        assertThat(result.getHeaders().getCacheControl()).isEqualTo("no-store");
        assertThat(result.getHeaders().getFirst(CoreAiClient.REQUEST_ID_HEADER)).isEqualTo("test-trace-id");
        assertThat(result.getHeaders().getFirst(HttpHeaders.SET_COOKIE)).isNull();
        assertThat(new String(result.getBody(), StandardCharsets.UTF_8)).contains("CHAT_NOT_FOUND");
        server.verify();
    }

    @Test
    void sendsCompletionOnTheLongRunningTransport() {
        var builder = RestClient.builder().baseUrl(BASE);
        var server = MockRestServiceServer.bindTo(builder).build();
        when(core.chatTurns()).thenReturn(builder.build());
        server.expect(requestTo(AI + "/completions")).andExpect(method(HttpMethod.POST))
                .andExpect(header("X-SBE-Delegation-Token", DELEGATION))
                .andExpect(header("X-SBE-Delegation-Scope", SCOPE))
                .andExpect(content().json("""
                        {"prompt":"Question","instructions":"Explain it","allowExternalProcessing":true}
                        """))
                .andRespond(withSuccess("{\"content\":\"Check zero.\"}", MediaType.APPLICATION_JSON));
        assertThat(client.complete(DELEGATION, SCOPE, "Question", "Explain it", true).getStatusCode())
                .isEqualTo(HttpStatus.OK);
        server.verify();
    }

    @Test
    void opensAnExternalSessionAndSendsOptionalContextWithTheTurn() {
        var builder = RestClient.builder().baseUrl(BASE);
        var server = MockRestServiceServer.bindTo(builder).build();
        var transport = builder.build();
        when(core.http()).thenReturn(transport);
        when(core.chatTurns()).thenReturn(transport);

        server.expect(requestTo(SESSIONS + "/42")).andExpect(method(HttpMethod.POST))
                .andExpect(header("X-SBE-Delegation-Scope", SCOPE))
                .andExpect(content().json("""
                        {"collectionTitle":"Workspace","title":"Session 42"}
                        """))
                .andRespond(withSuccess("{}", MediaType.APPLICATION_JSON));
        server.expect(requestTo(SESSIONS + "/42/ai-turns")).andExpect(method(HttpMethod.POST))
                .andExpect(header("X-SBE-Delegation-Scope", SCOPE))
                .andExpect(content().json("""
                        {"content":"Question","allowExternalProcessing":true,
                         "context":"Details","instructions":"Explain it"}
                        """))
                .andRespond(withStatus(HttpStatus.CREATED).contentType(MediaType.APPLICATION_JSON).body("{}"));
        assertThat(client.open(DELEGATION, SCOPE, 42, "Workspace", "Session 42").getStatusCode())
                .isEqualTo(HttpStatus.OK);
        assertThat(client.turn(DELEGATION, SCOPE, 42, "Question", true, "Details", "Explain it").getStatusCode())
                .isEqualTo(HttpStatus.CREATED);
        server.verify();
    }

    @Test
    void rejectsNonDelegationCredentialsBeforeContactingCore() {
        var error = assertThrows(ResponseStatusException.class,
                () -> client.open("Bearer normal-session", SCOPE, 1, "Workspace", "Session 1"));
        assertThat(error.getStatusCode()).isEqualTo(HttpStatus.UNAUTHORIZED);
        verifyNoInteractions(core);
    }
}

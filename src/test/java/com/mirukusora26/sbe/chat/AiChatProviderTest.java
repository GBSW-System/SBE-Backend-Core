package com.mirukusora26.sbe.chat;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.mockito.ArgumentCaptor;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;

import java.io.ByteArrayOutputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Flow;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.argThat;
import static org.mockito.Mockito.*;

/** 실제 키나 외부 요청 없이 제공자 우선순위와 응답 형식을 확인한다. */
class AiChatProviderTest {
    private static final JsonMapper JSON = new JsonMapper();
    private static final List<AiChatProvider.Turn> TURNS = List.of(new AiChatProvider.Turn("user", "함수 설명해 줘"));
    private static final String OPENAI_REPLY = """
            {"status":"completed","output":[{"type":"reasoning"},
             {"type":"message","role":"assistant","content":[{"type":"output_text","text":"함수를 설명할게요."}]}]}
            """;
    private static final String MODERATION_PASS = "{\"results\":[{\"flagged\":false}]}";

    @TempDir Path temp;

    @Test
    void usesFirstUsableDeclarationInFileIncludingAfterBlankDuplicates() throws Exception {
        Path file = Files.writeString(temp.resolve(".env"), """
                OPENAI_API_KEY=
                # OPENAI_API_KEY=ignored
                export CLAUDE_API_KEY='sample-claude-value' # example
                OPENAI_API_KEY=sample-openai-value
                ANTHROPIC_MODEL="sample-model"
                """);

        var selected = AiChatSettings.load(file, Map.of());
        assertEquals(AiChatSettings.Provider.CLAUDE, selected.provider);
        assertTrue("sample-claude-value".equals(selected.apiKey));
        assertEquals("sample-model", selected.model);
    }

    @Test
    void environmentOverrideKeepsFilePriority() throws Exception {
        Path file = Files.writeString(temp.resolve(".env"), """
                ANTHROPIC_API_KEY=sample-claude-value
                OPENAI_API_KEY=sample-openai-value
                """);
        var selected = AiChatSettings.load(file, Map.of("OPENAI_API_KEY", "env-openai-value",
                "ANTHROPIC_API_KEY", "env-claude-value", "CLAUDE_MODEL", "custom-model"));
        assertEquals(AiChatSettings.Provider.CLAUDE, selected.provider);
        assertTrue("env-claude-value".equals(selected.apiKey));
        assertEquals("custom-model", selected.model);
    }

    @Test
    void usesStableEnvironmentFallbackAndRemainsUnavailableWithoutKeys() throws Exception {
        Path missing = temp.resolve(".env");
        var selected = AiChatSettings.load(missing, Map.of("OPENAI_API_KEY", "sample-openai-value",
                "ANTHROPIC_API_KEY", "sample-claude-value"));
        assertEquals(AiChatSettings.Provider.OPENAI, selected.provider);
        assertEquals("gpt-6.1-terra", selected.model);
        assertNull(AiChatSettings.load(missing, Map.of()));
    }

    @Test
    void openAiChecksInputAndOutputOnTheSameProvider() throws Exception {
        var settings = AiChatSettings.load(temp.resolve(".env"), Map.of("OPENAI_API_KEY", "sample-openai-value"));
        var client = mock(HttpClient.class);
        stub(client, "/v1/moderations", MODERATION_PASS);
        stub(client, "/v1/responses", OPENAI_REPLY);

        assertEquals("함수를 설명할게요.", new AiChatProvider(JSON, settings, client).reply(TURNS));
        var ordered = inOrder(client);
        ordered.verify(client).<byte[]>sendAsync(argThat(r -> validRequest(r, "/v1/moderations")), any());
        ordered.verify(client).<byte[]>sendAsync(argThat(r -> validRequest(r, "/v1/responses")), any());
        ordered.verify(client).<byte[]>sendAsync(argThat(r -> validRequest(r, "/v1/moderations")), any());
        ordered.verifyNoMoreInteractions();
    }

    @Test
    void blocksFlaggedOutputAndNeverSwitchesToClaude() throws Exception {
        var settings = AiChatSettings.load(temp.resolve(".env"), Map.of("OPENAI_API_KEY", "sample-openai-value",
                "ANTHROPIC_API_KEY", "sample-claude-value"));
        var client = mock(HttpClient.class);
        var pass = response(MODERATION_PASS);
        var flagged = response("{\"results\":[{\"flagged\":true}]}");
        when(client.<byte[]>sendAsync(argThat(r -> validRequest(r, "/v1/moderations")), any()))
                .thenReturn(pass)
                .thenReturn(flagged);
        stub(client, "/v1/responses", OPENAI_REPLY);

        assertEquals(AiChatProvider.Reason.BLOCKED, assertThrows(AiChatProvider.Failure.class,
                () -> new AiChatProvider(JSON, settings, client).reply(TURNS)).reason());
        verify(client, never()).<byte[]>sendAsync(argThat(r -> r != null && "api.anthropic.com".equals(r.uri().getHost())), any());
    }

    @Test
    void claudeIgnoresReasoningAndExtractsText() {
        var output = JSON.readTree("""
                {"stop_reason":"end_turn","content":[{"type":"thinking","thinking":"internal"},
                 {"type":"text","text":"안녕하세요"}]}
                """);
        assertEquals("안녕하세요", AiChatProvider.parseReply(AiChatSettings.Provider.CLAUDE, output));
        var refusal = JSON.readTree("{\"stop_reason\":\"refusal\"}");
        assertEquals(AiChatProvider.Reason.BLOCKED, assertThrows(AiChatProvider.Failure.class,
                () -> AiChatProvider.parseReply(AiChatSettings.Provider.CLAUDE, refusal)).reason());
    }

    @Test
    void extendedContextIsModeratedAndReachesTheModelInFull() throws Exception {
        var settings = AiChatSettings.load(temp.resolve(".env"), Map.of("OPENAI_API_KEY", "sample-openai-value"));
        var client = mock(HttpClient.class);
        var twoSegments = response("{\"results\":[{\"flagged\":false},{\"flagged\":false}]}");
        var outputModeration = response(MODERATION_PASS);
        when(client.<byte[]>sendAsync(argThat(r -> validRequest(r, "/v1/moderations")), any()))
                .thenReturn(twoSegments)
                .thenReturn(outputModeration);
        stub(client, "/v1/responses", OPENAI_REPLY);
        String code = "# notes\n".repeat(500) + "print(3)\n";
        String context = "\n\n[Reference]\n" + code;
        String full = TURNS.getFirst().content() + context;

        assertEquals("함수를 설명할게요.", new AiChatProvider(JSON, settings, client).reply(TURNS, context, "Explain the reference."));

        var sends = ArgumentCaptor.forClass(HttpRequest.class);
        verify(client, times(3)).<byte[]>sendAsync(sends.capture(), any());
        var moderation = requestBody(sends.getAllValues().getFirst()).path("input");
        assertEquals(2, moderation.size());
        assertTrue(full.startsWith(moderation.path(0).stringValue()));
        assertTrue(full.endsWith(moderation.path(1).stringValue()));
        var generation = requestBody(sends.getAllValues().get(1));
        assertEquals(full, generation.path("input").path(0).path("content").stringValue());
        assertEquals("disabled", generation.path("truncation").stringValue());
    }

    @Test
    void standaloneCompletionReturnsProviderTextAndRetainsSafetyInstructions() throws Exception {
        var settings = AiChatSettings.load(temp.resolve(".env"), Map.of("OPENAI_API_KEY", "sample-openai-value"));
        var client = mock(HttpClient.class);
        stub(client, "/v1/moderations", MODERATION_PASS);
        stub(client, "/v1/responses", OPENAI_REPLY);
        var provider = new AiChatProvider(JSON, settings, client);
        assertEquals("함수를 설명할게요.", provider.complete("Reference material", "Explain one term."));

        var sends = ArgumentCaptor.forClass(HttpRequest.class);
        verify(client, times(3)).<byte[]>sendAsync(sends.capture(), any());
        var completion = requestBody(sends.getAllValues().get(1));
        assertEquals("Reference material", completion.path("input").path(0).path("content").stringValue());
        assertTrue(completion.path("instructions").stringValue().contains("school safety and privacy"));
        assertTrue(completion.path("instructions").stringValue().endsWith("Explain one term."));
    }

    private static JsonNode requestBody(HttpRequest request) {
        var result = new CompletableFuture<byte[]>();
        request.bodyPublisher().orElseThrow().subscribe(new Flow.Subscriber<ByteBuffer>() {
            private final ByteArrayOutputStream bytes = new ByteArrayOutputStream();

            @Override public void onSubscribe(Flow.Subscription subscription) { subscription.request(Long.MAX_VALUE); }
            @Override public void onNext(ByteBuffer value) {
                byte[] chunk = new byte[value.remaining()];
                value.get(chunk);
                bytes.writeBytes(chunk);
            }
            @Override public void onError(Throwable failure) { result.completeExceptionally(failure); }
            @Override public void onComplete() { result.complete(bytes.toByteArray()); }
        });
        return JSON.readTree(result.join());
    }

    private static boolean validRequest(HttpRequest request, String path) {
        return request != null && request.uri().equals(URI.create("https://api.openai.com" + path))
                && request.headers().firstValue("Authorization").orElse("").equals("Bearer sample-openai-value");
    }

    private static void stub(HttpClient client, String path, String data) {
        var reply = response(data);
        when(client.<byte[]>sendAsync(argThat(r -> validRequest(r, path)), any())).thenReturn(reply);
    }

    @SuppressWarnings("unchecked")
    private static CompletableFuture<HttpResponse<byte[]>> response(String data) {
        HttpResponse<byte[]> response = mock(HttpResponse.class);
        when(response.statusCode()).thenReturn(200);
        when(response.body()).thenReturn(data.getBytes(java.nio.charset.StandardCharsets.UTF_8));
        return CompletableFuture.completedFuture(response);
    }
}

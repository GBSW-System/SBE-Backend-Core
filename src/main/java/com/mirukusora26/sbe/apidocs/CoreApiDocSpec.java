package com.mirukusora26.sbe.apidocs;

import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletRequestWrapper;
import java.util.Locale;
import org.springdoc.webmvc.api.OpenApiWebMvcResource;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.stereotype.Component;
import tools.jackson.core.JacksonException;

/** 별도의 HTTP 연결 없이 내장 Springdoc에서 현재 코어의 JSON 명세를 얻는다. */
@Component
class CoreApiDocSpec {
    private static final String PATH = "/v3/api-docs";
    private final ObjectProvider<OpenApiWebMvcResource> resource;

    CoreApiDocSpec(ObjectProvider<OpenApiWebMvcResource> resource) {
        this.resource = resource;
    }

    byte[] read(HttpServletRequest request) {
        var generator = resource.getIfAvailable();
        if (generator == null) throw new ApiDocsSources.Failure(ApiDocsSources.Reason.UNAVAILABLE);
        try {
            var json = generator.openapiJson(new HttpServletRequestWrapper(request) {
                @Override public String getServletPath() { return PATH; }
                @Override public String getRequestURI() { return getContextPath() + PATH; }
                @Override public StringBuffer getRequestURL() {
                    StringBuffer original = request.getRequestURL();
                    original.setLength(original.length() - request.getRequestURI().length());
                    return original.append(getRequestURI());
                }
            }, PATH, Locale.ROOT);
            if (json.length > ApiDocsSources.MAX_DOCUMENT_BYTES) {
                throw new ApiDocsSources.Failure(ApiDocsSources.Reason.INVALID_DOCUMENT);
            }
            return json;
        } catch (JacksonException e) {
            throw new ApiDocsSources.Failure(ApiDocsSources.Reason.INVALID_DOCUMENT);
        }
    }
}

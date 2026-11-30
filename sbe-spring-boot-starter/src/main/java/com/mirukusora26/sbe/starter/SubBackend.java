package com.mirukusora26.sbe.starter;

import java.util.regex.Pattern;

/**
 * 서비스 레지스트리에 등록한 코드를 공개 HTTP 경로와 연결한다.
 *
 * @param serviceCode 레지스트리에서 사용하는 하위 서비스의 영문 소문자 코드
 */
public record SubBackend(String serviceCode) {
    /** 서비스 등록 API와 동일하게 첫 글자를 영문 소문자로 제한하고 전체 길이를 64자로 제한한다. */
    private static final Pattern CODE = Pattern.compile("[a-z][a-z0-9_-]{0,63}");

    /**
     * 서비스 코드가 공개 경로의 한 구간으로 쓰일 수 있도록 허용 문자와 길이를 검사한다.
     *
     * @param serviceCode 레지스트리에서 사용하는 하위 서비스 코드
     * @throws IllegalArgumentException 코드가 비어 있거나 허용 형식에 맞지 않는 경우
     */
    public SubBackend {
        if (serviceCode == null || !CODE.matcher(serviceCode).matches()) {
            throw new IllegalArgumentException("서비스 코드는 소문자로 시작하는 영문 소문자·숫자·밑줄·하이픈 1~64자입니다.");
        }
    }

    /**
     * 이 서비스의 모든 HTTP 엔드포인트가 공유할 경로를 만든다.
     *
     * @return 서비스 코드가 붙은 API 경로 접두사
     */
    public String apiPrefix() {
        return "/api/" + serviceCode;
    }
}

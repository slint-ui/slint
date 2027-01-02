#!/usr/bin/env bash
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

. "$(dirname "${BASH_SOURCE[0]}")/helpers.sh"

# R2 derives S3 credentials from an ordinary R2 API token, so publishing needs
# no second credential:
#
#   Access Key ID      the token's id
#   Secret Access Key  SHA-256 of the token's value
#
# https://developers.cloudflare.com/r2/api/tokens/
derive_s3_credentials() {
    [ -n "${AWS_ACCESS_KEY_ID:-}" ] && [ -n "${AWS_SECRET_ACCESS_KEY:-}" ] && return 0
    require_tools curl
    require_env CLOUDFLARE_API_TOKEN CLOUDFLARE_ACCOUNT_ID

    AWS_SECRET_ACCESS_KEY="$(printf "%s" "$CLOUDFLARE_API_TOKEN" | sha256sum | cut -d' ' -f1)"

    # The id is not secret, so it can come from a plain variable. Account-owned
    # tokens cannot be looked up through /user/tokens/verify, which is why the
    # override exists at all.
    if [ -n "${CLOUDFLARE_R2_TOKEN_ID:-}" ]; then
        AWS_ACCESS_KEY_ID="$CLOUDFLARE_R2_TOKEN_ID"
    else
        require_tools jq
        log "Looking up the token id"
        AWS_ACCESS_KEY_ID="$(curl -sS --fail \
            -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
            https://api.cloudflare.com/client/v4/user/tokens/verify |
            jq -r '.result.id // empty')" ||
            die "could not verify the API token; set CLOUDFLARE_R2_TOKEN_ID for an account-owned token"
        [ -n "$AWS_ACCESS_KEY_ID" ] ||
            die "the token verified but reported no id; set CLOUDFLARE_R2_TOKEN_ID"
    fi

    AWS_ENDPOINT_URL="${AWS_ENDPOINT_URL:-https://$CLOUDFLARE_ACCOUNT_ID.r2.cloudflarestorage.com}"
    export AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_ENDPOINT_URL
}

aws_s3() {
    derive_s3_credentials
    # R2 rejects the flexible checksums the CLI started sending by default.
    AWS_DEFAULT_REGION="${AWS_DEFAULT_REGION:-auto}" \
    AWS_REQUEST_CHECKSUM_CALCULATION=when_required \
    AWS_RESPONSE_CHECKSUM_VALIDATION=when_required \
        aws s3 "$@" --endpoint-url "$AWS_ENDPOINT_URL" --only-show-errors
}

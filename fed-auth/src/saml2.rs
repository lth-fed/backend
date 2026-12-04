//! `SAML2` service provider for LU (`SwamID`).
//!
//! The flow is the ordinary SP-initiated web browser SSO profile: we redirect the browser to the
//! `IdP` with a signed `AuthnRequest`, the `IdP` posts a signed `Response` back to `/saml2/acs`, and we
//! turn the asserted attributes into a [`ValidatedUser`] (an internal `OIDC` provider session).
//!
//! Replay protection deliberately lives in Postgres: `saml2_request_id_cache` holds the ids of the
//! requests we are waiting for, and the ACS claims (deletes) exactly one row before accepting a
//! response. An assertion can therefore not be replayed without its request id, so the library's
//! replay cache is a no-op here.

use std::collections::HashMap;
use std::ops::Deref;

use base64::Engine as _;
use chrono::Utc;
use color_eyre::eyre::{Context as _, ContextCompat as _};
use gamlastan::bindings::redirect::{RedirectEncodeParams, redirect_encode};
use gamlastan::core::assertion::attribute::{Attribute, AttributeValue};
use gamlastan::core::constants::{ATTRNAME_FORMAT_URI, BINDING_HTTP_POST, BINDING_HTTP_REDIRECT};
use gamlastan::core::protocol::{Response, ResponseRef};
use gamlastan::crypto::keys::loader;
use gamlastan::crypto::{KeyUsage, KeysManager, SamlSigner, SamlVerifier, VerifyResult};
use gamlastan::metadata::{
    AttributeConsumingService, ContactPerson, ContactType, Endpoint, EntityDescriptor, EntityRoles,
    Extensions, IndexedEndpoint, KeyDescriptor, LocalizedName, LocalizedUri, Organization,
    RequestedAttribute, RoleDescriptorBase, SpSsoDescriptor, SsoDescriptorBase,
};
use gamlastan::profiles::sso::sp::{
    create_authn_request, process_response_with_verified_signatures,
};
use gamlastan::profiles::sso::web_browser::{AuthnRequestOptions, AuthnResult};
use gamlastan::security::{ReplayCache, SecurityConfig};
use gamlastan::xml::{SamlSerialize as _, parse_saml, parse_secure, parse_secure_metadata};
use minilith_errors::{MinilithErrorOptionExt as _, MinilithErrorResultExt as _, MinilithResult};
use poem::http::StatusCode;
use poem_openapi::OpenApi;
use poem_openapi::payload::{Binary, Form, Response as ApiResponse};

use crate::context::{ValidatedAuthSession, ValidatedUser};
use crate::{Context, ContextWrapper};

/// The LU `IdP` metadata. Only the single `EntityDescriptor` for `idpv4.lu.se` is used.
const IDP_METADATA_URL: &str = "https://idpv4.lu.se/idp/shibboleth";
/// `rsa-sha256` is the only redirect signature algorithm `SwamID` accepts.
const SIG_ALG: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";

const SUBJECT_ID_ATTR: &str = "urn:oasis:names:tc:SAML:attribute:subject-id";
const EMAIL_ATTR: &str = "urn:oid:0.9.2342.19200300.100.1.3";
const DISPLAY_NAME_ATTR: &str = "urn:oid:2.16.840.1.113730.3.1.241";

const ENTITY_EXTENSIONS: &str = r#"<md:Extensions xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" xmlns:mdattr="urn:oasis:names:tc:SAML:metadata:attribute" xmlns:samla="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:mdrpi="urn:oasis:names:tc:SAML:metadata:rpi" xmlns:mdui="urn:oasis:names:tc:SAML:metadata:ui" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:remd="http://refeds.org/metadata">
    <mdattr:EntityAttributes>
        <samla:Attribute Name="http://macedir.org/entity-category" NameFormat="urn:oasis:names:tc:SAML:2.0:attrname-format:uri">
            <samla:AttributeValue>https://refeds.org/category/personalized</samla:AttributeValue>
        </samla:Attribute>
    </mdattr:EntityAttributes>
        <mdrpi:RegistrationInfo registrationAuthority="http://www.swamid.se/" registrationInstant="2026-05-13T11:22:11Z">
        <mdrpi:RegistrationPolicy xml:lang="en">http://swamid.se/policy/mdrps</mdrpi:RegistrationPolicy>
    </mdrpi:RegistrationInfo>
</md:Extensions>"#;
const SP_EXTENSIONS: &str = r#"<md:Extensions xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" xmlns:mdattr="urn:oasis:names:tc:SAML:metadata:attribute" xmlns:samla="urn:oasis:names:tc:SAML:2.0:assertion" xmlns:mdrpi="urn:oasis:names:tc:SAML:metadata:rpi" xmlns:mdui="urn:oasis:names:tc:SAML:metadata:ui" xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:remd="http://refeds.org/metadata">
    <mdui:UIInfo>
        <mdui:DisplayName xml:lang="en">Teknologappen and guild logins for members of TLTH</mdui:DisplayName>
        <mdui:DisplayName xml:lang="sv">Teknologappen och sektionsinlogg för medlemmar i TLTH</mdui:DisplayName>
        <mdui:Description xml:lang="sv">Teknologappenlogin, utvecklat av E, D, och F-sektionen</mdui:Description>
        <mdui:Description xml:lang="en">Teknologappen login, developed by the E, D, and F guilds</mdui:Description>
        <mdui:InformationURL xml:lang="sv">https://teknologappen.se</mdui:InformationURL>
        <mdui:InformationURL xml:lang="en">https://teknologappen.se</mdui:InformationURL>
        <mdui:PrivacyStatementURL xml:lang="en">https://auth.teknologappen.se/privacy-statement/</mdui:PrivacyStatementURL>
        <mdui:PrivacyStatementURL xml:lang="sv">https://auth.teknologappen.se/privacy-statement/</mdui:PrivacyStatementURL>
    </mdui:UIInfo>
</md:Extensions>"#;
/// The REFEDS security contact. gamlastan's typed [`ContactPerson`] cannot carry the
/// `remd:contactType` attribute, so it is spliced into the serialized metadata.
const SECURITY_CONTACT: &str = r#"<md:ContactPerson contactType="other" remd:contactType="http://refeds.org/metadata/contactType/security" xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" xmlns:remd="http://refeds.org/metadata">
    <md:Company>E-sektionen inom TLTH</md:Company>
    <md:GivenName>Informationschef</md:GivenName>
    <md:EmailAddress>informationschef@esek.se</md:EmailAddress>
</md:ContactPerson>"#;

/// Everything we need to speak `SAML2` with the LU `IdP` and to describe ourselves to `SwamID`.
pub struct Saml {
    /// Our entity id, also the `Issuer` of every request we send.
    pub entity_id: String,
    /// Where the `IdP` posts responses, and the `Destination` those responses must carry.
    pub acs_url: String,
    idp_entity_id: String,
    idp_sso_redirect: String,
    signer: SamlSigner,
    verifier: SamlVerifier,
    config: SecurityConfig,
    /// The base64 body (no PEM armor) of our certificate, as advertised in the metadata.
    cert_body: String,
}

impl Saml {
    /// # Errors
    ///
    /// If the `IdP` metadata cannot be fetched or parsed, if it advertises no signing certificate or
    /// redirect SSO endpoint, or if `SAML_PRIVATE_KEY` / `SAML_CERTIFICATE` are missing or invalid.
    pub async fn new(api_domain: &str) -> color_eyre::Result<Self> {
        let metadata = reqwest::get(IDP_METADATA_URL)
            .await?
            .error_for_status()?
            .text()
            .await?;
        // `parse_secure_metadata` instead of `parse_secure`: the IdP metadata contains comments.
        let doc = parse_secure_metadata(&metadata)?;
        let idp = parse_saml::<gamlastan::metadata::EntityDescriptorRef>(&doc)?.to_owned();
        let idp_sso = idp
            .roles
            .idp_sso_descriptors()
            .first()
            .wrap_err("LU IdP metadata contains no IdP SSO descriptor")?;
        let idp_sso_redirect = idp_sso
            .single_sign_on_services
            .iter()
            .find(|endpoint| endpoint.binding == BINDING_HTTP_REDIRECT)
            .wrap_err("LU IdP metadata contains no HTTP-Redirect SSO endpoint")?
            .location
            .clone();
        let idp_certs = idp_sso.signing_certificates_der();
        if idp_certs.is_empty() {
            color_eyre::eyre::bail!("LU IdP metadata contains no signing certificate");
        }

        let key_pem = env_pem("SAML_PRIVATE_KEY")?;
        let cert_pem = env_pem("SAML_CERTIFICATE")?;
        let cert_body = pem_body(&cert_pem)
            .wrap_err("`SAML_CERTIFICATE` is not a base64 encoded PEM certificate")?;

        let mut signing_keys = KeysManager::new();
        let mut key = loader::load_pem_auto(&key_pem, None)?;
        key.usage = KeyUsage::Sign;
        signing_keys.add_key(key);

        let mut verification_keys = KeysManager::new();
        for cert in idp_certs {
            verification_keys.add_trusted_cert(cert);
        }

        Ok(Self {
            entity_id: format!("{api_domain}/saml2/"),
            acs_url: format!("{api_domain}/saml2/acs"),
            idp_entity_id: idp.entity_id,
            idp_sso_redirect,
            signer: SamlSigner::new(signing_keys),
            verifier: SamlVerifier::new(verification_keys),
            // The IdP is free to sign either the response or the assertion, so the profile's
            // per-element checks are off and `verify_signatures` requires at least one verified
            // signature instead.
            config: SecurityConfig {
                require_signed_assertions: false,
                require_signed_responses: false,
                ..SecurityConfig::default()
            },
            cert_body,
        })
    }

    /// Creates an `AuthnRequest` and returns its id (our session id) with the signed redirect URL.
    ///
    /// # Errors
    ///
    /// If the request cannot be built, serialized or signed.
    pub fn authn_redirect(&self) -> MinilithResult<(String, String)> {
        let request = create_authn_request(&AuthnRequestOptions {
            sp_entity_id: self.entity_id.clone(),
            acs_url: Some(self.acs_url.clone()),
            protocol_binding: Some(BINDING_HTTP_POST.to_owned()),
            force_authn: Some(true),
            provider_name: Some("Teknologappen".to_owned()),
            destination: Some(self.idp_sso_redirect.clone()),
            ..AuthnRequestOptions::default()
        })
        .wrap_err_internal("saml2: failed to create the authentication request")?;
        let id = request.base.id.clone();
        let xml = request
            .to_xml_string()
            .wrap_err_internal("saml2: failed to serialize the authentication request")?;
        let url = redirect_encode(&RedirectEncodeParams {
            saml_xml: xml.as_bytes(),
            is_request: true,
            destination: &self.idp_sso_redirect,
            relay_state: None,
            signer: Some((&self.signer, SIG_ALG)),
        })
        .wrap_err_internal("saml2: failed to sign the authentication request")?;
        Ok((id, url))
    }

    /// Decodes and signature-verifies an ACS response.
    ///
    /// # Errors
    ///
    /// [`bad_frontend_code`](minilith_errors::MinilithEndpointError::bad_frontend_code) if the
    /// response is not a base64 encoded `SAML2` response. Internal if it carries no signature or a
    /// signature that does not verify (that is either an attack or a rotated `IdP` certificate).
    pub fn parse_response(&self, saml_response: &str) -> MinilithResult<IncomingResponse> {
        let xml = base64::prelude::BASE64_STANDARD
            .decode(saml_response.trim())
            .wrap_err_bad_frontend("saml2: SAMLResponse is not base64")?;
        let xml =
            String::from_utf8(xml).wrap_err_bad_frontend("saml2: SAMLResponse is not UTF-8")?;
        let doc =
            parse_secure(&xml).wrap_err_bad_frontend("saml2: SAMLResponse is not valid XML")?;
        let response = parse_saml::<ResponseRef>(&doc)
            .wrap_err_bad_frontend("saml2: SAMLResponse is not a SAML2 response")?
            .to_owned();

        // The signed element ids must come from verification of exactly this document.
        let mut verified_ids = Vec::new();
        let results = self
            .verifier
            .verify_all_enveloped(&xml)
            .wrap_err_internal("saml2: failed to verify the response signature")?;
        for result in &results {
            match result {
                VerifyResult::Valid { references, .. } => verified_ids.extend(
                    references
                        .iter()
                        .filter(|reference| reference.digest_verified)
                        .map(|reference| reference.uri.trim_start_matches('#').to_owned()),
                ),
                VerifyResult::Invalid { reason } => {
                    return Err(minilith_errors::MinilithEndpointError::internal_error(
                        "saml2: invalid response signature",
                        reason,
                    ));
                }
            }
        }
        // Either the response envelope or an assertion must be the signed element. The profile's
        // own per-element requirements are off (see `SecurityConfig`), so this is the check that
        // keeps an unrelated `ds:Signature` from counting as "the response is signed".
        let signed = verified_ids.contains(&response.base.id)
            || response
                .assertions
                .iter()
                .any(|assertion| verified_ids.contains(&assertion.id));
        if !signed {
            return Err(minilith_errors::MinilithEndpointError::internal_error(
                "saml2: neither the response nor an assertion is signed",
                "",
            ));
        }

        let request_id =
            response.base.in_response_to.clone().wrap_err_bad_frontend(
                "saml2: response is not a reply to an authentication request",
            )?;
        Ok(IncomingResponse {
            request_id,
            response,
            verified_ids,
        })
    }

    /// Runs the SP profile checks (audience, recipient, destination, `InResponseTo`, times) on a
    /// response decoded by [`Saml::parse_response`] and extracts the authentication result.
    ///
    /// # Errors
    ///
    /// Internal if the response does not satisfy the profile.
    pub fn validate(&self, incoming: &IncomingResponse) -> MinilithResult<AuthnResult> {
        let verified_ids: Vec<&str> = incoming.verified_ids.iter().map(String::as_str).collect();
        process_response_with_verified_signatures(
            &incoming.response,
            &self.config,
            &NO_REPLAY_CACHE,
            &self.entity_id,
            &self.acs_url,
            Some(&incoming.request_id),
            &self.idp_entity_id,
            &verified_ids,
            Utc::now(),
        )
        .wrap_err_internal("saml2: response failed validation")
    }

    /// Maps the asserted attributes onto our user. Only attribute values are read (no free text).
    ///
    /// # Errors
    ///
    /// Internal if the `subject-id` attribute is missing or not from LU.
    pub fn user(authn: &AuthnResult) -> MinilithResult<ValidatedUser> {
        let attribute = |name: &str| -> Option<&str> {
            authn
                .attributes
                .iter()
                .find(|attribute| attribute.name == name)
                .and_then(|attribute| attribute.values.first())
                .and_then(AttributeValue::as_str)
        };

        let sub = attribute(SUBJECT_ID_ATTR)
            .wrap_err_internal("saml2: no subject-id attribute")?
            .strip_suffix("@lu.se")
            .wrap_err_internal("saml2: subject-id is not a LU id")?;
        Ok(ValidatedUser {
            sub: format!("lund-university:{sub}"),
            email: attribute(EMAIL_ATTR).map(ToOwned::to_owned),
            full_name: attribute(DISPLAY_NAME_ATTR).map(ToOwned::to_owned),
            language: None,
        })
    }

    /// The SP metadata document we publish to `SwamID`.
    ///
    /// # Errors
    ///
    /// Internal if serialization fails.
    pub fn metadata(&self) -> MinilithResult<Vec<u8>> {
        let metadata = self
            .entity_descriptor()
            .to_xml_string()
            .wrap_err_internal("saml2: failed to serialize the metadata")?;
        // `ContactPerson*` is the last child we emit, so appending before the root close tag keeps
        // the schema-mandated ordering.
        let metadata = metadata.replacen(
            "</md:EntityDescriptor>",
            &format!("{SECURITY_CONTACT}</md:EntityDescriptor>"),
            1,
        );
        Ok(metadata.into_bytes())
    }

    fn entity_descriptor(&self) -> EntityDescriptor {
        EntityDescriptor {
            entity_id: self.entity_id.clone(),
            extensions: Some(Extensions::new(ENTITY_EXTENSIONS)),
            roles: EntityRoles::Roles {
                idp_sso: vec![],
                sp_sso: vec![self.sp_sso_descriptor()],
                authn_authority: vec![],
                attr_authority: vec![],
                pdp: vec![],
            },
            organization: Some(Organization {
                extensions: None,
                organization_names: vec![localized_name("se", "Utvecklarna bakom Teknologappen")],
                organization_display_names: vec![localized_name(
                    "en",
                    "The developers behind Teknologappen",
                )],
                organization_urls: vec![LocalizedUri {
                    lang: "en".to_owned(),
                    value: "https://teknologappen.se".to_owned(),
                }],
            }),
            contact_persons: vec![
                contact(ContactType::Technical),
                contact(ContactType::Support),
                contact(ContactType::Administrative),
            ],
            // Optional metadata fields we do not use, kept explicit so the struct stays complete.
            id: None,
            valid_until: None,
            cache_duration: None,
            has_signature: false,
            additional_metadata_locations: vec![],
        }
    }

    fn sp_sso_descriptor(&self) -> SpSsoDescriptor {
        let key_info = format!(
            r#"<ds:KeyInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo>"#,
            self.cert_body
        );
        let requested_attribute = |name: &str, friendly_name: &str| RequestedAttribute {
            attribute: Attribute {
                name: name.to_owned(),
                name_format: Some(ATTRNAME_FORMAT_URI.to_owned()),
                friendly_name: Some(friendly_name.to_owned()),
                values: vec![],
            },
            is_required: Some(true),
        };
        SpSsoDescriptor {
            sso_base: SsoDescriptorBase {
                base: RoleDescriptorBase {
                    extensions: Some(Extensions::new(SP_EXTENSIONS)),
                    key_descriptors: vec![KeyDescriptor::signing(key_info)],
                    ..RoleDescriptorBase::new(vec![
                        "urn:oasis:names:tc:SAML:2.0:protocol".to_owned(),
                    ])
                },
                artifact_resolution_services: vec![],
                single_logout_services: vec![Endpoint::new(
                    BINDING_HTTP_REDIRECT,
                    format!("{}slo", self.entity_id),
                )],
                manage_name_id_services: vec![],
                name_id_formats: vec![],
            },
            authn_requests_signed: Some(true),
            // LU signs the response, not the assertions, so do not claim otherwise.
            want_assertions_signed: None,
            assertion_consumer_services: vec![IndexedEndpoint::new(
                Endpoint::new(BINDING_HTTP_POST, &self.acs_url),
                0,
            )],
            attribute_consuming_services: vec![AttributeConsumingService {
                index: 1,
                is_default: None,
                service_names: vec![
                    localized_name("sv", "Teknologappens inloggningstjänst"),
                    localized_name("en", "The login service for teknologappen"),
                ],
                service_descriptions: vec![],
                requested_attributes: vec![
                    requested_attribute(SUBJECT_ID_ATTR, "samlSubjectID"),
                    requested_attribute(EMAIL_ATTR, "mail"),
                    requested_attribute(DISPLAY_NAME_ATTR, "displayName"),
                ],
            }],
        }
    }
}

/// A signature-verified ACS response.
pub struct IncomingResponse {
    /// The id of the `AuthnRequest` this is a reply to; it is also our session id.
    pub request_id: String,
    response: Response,
    verified_ids: Vec<String>,
}

/// gamlastan requires a replay cache, but replay protection is the single-use row in
/// `saml2_request_id_cache` (see the module docs), so this one accepts every id.
struct NoReplayCache;
impl ReplayCache for NoReplayCache {
    fn check_and_insert(&self, _id: &str, _expiry: chrono::DateTime<Utc>) -> bool {
        true
    }
    fn cleanup(&self) {}
}
static NO_REPLAY_CACHE: NoReplayCache = NoReplayCache;

fn localized_name(lang: &str, value: &str) -> LocalizedName {
    LocalizedName {
        lang: lang.to_owned(),
        value: value.to_owned(),
    }
}

fn contact(contact_type: ContactType) -> ContactPerson {
    ContactPerson {
        contact_type,
        extensions: None,
        company: Some("E-sektionen inom TLTH".to_owned()),
        given_name: Some("Informationschef".to_owned()),
        sur_name: None,
        email_addresses: vec!["informationschef@esek.se".to_owned()],
        telephone_numbers: vec![],
    }
}

/// Reads a base64 encoded PEM document from the environment.
fn env_pem(variable: &str) -> color_eyre::Result<Vec<u8>> {
    let value = std::env::var(variable).wrap_err(format!("`{variable}` not detected"))?;
    base64::prelude::BASE64_STANDARD
        .decode(value)
        .wrap_err(format!("`{variable}` not base64 encoded"))
}

/// Extracts the base64 body of the first PEM block, i.e. what goes into `<ds:X509Certificate>`.
fn pem_body(pem: &[u8]) -> Option<String> {
    let pem = std::str::from_utf8(pem).ok()?;
    let mut body = String::new();
    let mut in_block = false;
    for line in pem.lines().map(str::trim) {
        if line.starts_with("-----BEGIN") {
            in_block = true;
        } else if line.starts_with("-----END") {
            return (!body.is_empty()).then_some(body);
        } else if in_block {
            body.push_str(line);
        }
    }
    None
}

#[derive(Clone)]
pub(crate) struct SamlRouter {
    pub context: ContextWrapper,
}
impl Deref for SamlRouter {
    type Target = Context;
    fn deref(&self) -> &Self::Target {
        &self.context
    }
}
#[OpenApi]
impl SamlRouter {
    /// Returns the `SAML2` metadata.
    ///
    /// The body actually is `application/xml` but since [`poem_openapi`] is cringe I can't just
    /// add a string as an XML response.
    #[oai(path = "/metadata", method = "get")]
    async fn metadata(&self) -> MinilithResult<ApiResponse<Binary<Vec<u8>>>> {
        let metadata = self.saml.metadata()?;
        Ok(ApiResponse::new(Binary(metadata))
            .header("content-type", "application/xml; charset=utf-8"))
    }
    /// Consumes a `SAML2` response from the LU `IdP` and starts the `OIDC` session.
    #[oai(path = "/acs", method = "post")]
    async fn acs(&self, body: Form<HashMap<String, String>>) -> MinilithResult<ApiResponse<()>> {
        let saml_response = body
            .get("SAMLResponse")
            .wrap_err_bad_frontend("saml2: no SAMLResponse in body")?;
        let incoming = self.saml.parse_response(saml_response)?;
        let authn = self.saml.validate(&incoming)?;

        // Claiming (deleting) the id makes each response single-use, also under concurrent
        // submissions: exactly one request sees the row.
        sqlx::query_scalar!(
            "delete from saml2_request_id_cache where id = $1 returning id",
            incoming.request_id
        )
        .fetch_optional(&self.db)
        .await?
        // A replayed ACS form (browser reload) lands here too, so this is not an incident.
        .wrap_err_bad_frontend("saml2: response to an unknown or already used request")?;

        let session = self
            .get_session(&incoming.request_id)
            .await?
            .wrap_err_internal("saml2 response to non-existing session")?;
        let user = Saml::user(&authn)?;
        self.validate_session(&incoming.request_id, &user).await?;
        Ok(ApiResponse::new(()).status(StatusCode::SEE_OTHER).header(
            "location",
            self.provider_callback_next_url(
                &incoming.request_id,
                &ValidatedAuthSession { session, user },
            )
            .await
            .wrap_err_internal("noalert failed to send callback")?,
        ))
    }
}

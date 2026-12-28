//! What `web/aws/setup.sh` and `build-image.sh` have made in an account, by its tag, so that an
//! admin can choose from it, and where a type of machine is offered. All of it only looks.

use super::types::{Image, SecurityGroup, Subnet};
use super::xml::{Odd, Part};
use super::{Ec2, Ec2Error, InstanceType, PAGE};

/// An image, with what a person tells it from others by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedImage {
    pub id: String,
    pub name: String,
    pub description: String,
    pub image: Image,
}

impl NamedImage {
    fn read(of: Part<'_>) -> Result<NamedImage, Odd> {
        let (id, image) = Image::read(of)?;
        Ok(NamedImage {
            id,
            name: of.text("name")?.unwrap_or_default(),
            description: of.text("description")?.unwrap_or_default(),
            image,
        })
    }
}

fn asked(all: &[(&str, &str)]) -> Vec<(String, String)> {
    let all = [("MaxResults", PAGE)]
        .into_iter()
        .chain(all.iter().copied());
    all.map(|(name, value)| (name.into(), value.into()))
        .collect()
}

impl Ec2 {
    /// All with this tag, which others in the account may have set too.
    pub async fn subnets_tagged(
        &self,
        (key, value): (&str, &str),
    ) -> Result<Vec<(String, Subnet)>, Ec2Error> {
        let name = format!("tag:{key}");
        let filter = (&*name, value);
        self.list("DescribeSubnets", "subnetSet", filter, Subnet::read)
            .await
    }

    pub async fn security_groups_tagged(
        &self,
        (key, value): (&str, &str),
    ) -> Result<Vec<(String, SecurityGroup)>, Ec2Error> {
        let name = format!("tag:{key}");
        let (action, set) = ("DescribeSecurityGroups", "securityGroupInfo");
        self.list(action, set, (&name, value), SecurityGroup::read)
            .await
    }

    /// Only those of the account itself: anybody can put a tag on a public one.
    pub async fn images_tagged(
        &self,
        (key, value): (&str, &str),
    ) -> Result<Vec<NamedImage>, Ec2Error> {
        let name = format!("tag:{key}");
        let asked = asked(&[
            ("Owner.1", "self"),
            ("Filter.1.Name", &name),
            ("Filter.1.Value.1", value),
        ]);
        self.every("DescribeImages", "imagesSet", asked, NamedImage::read)
            .await
    }

    /// In which zones of the region each of these types is offered.
    pub async fn offered(&self, types: &[InstanceType]) -> Result<Vec<(String, String)>, Ec2Error> {
        let mut asked = asked(&[
            ("LocationType", "availability-zone"),
            ("Filter.1.Name", "instance-type"),
        ]);
        for (number, one) in types.iter().enumerate() {
            let name = format!("Filter.1.Value.{}", number + 1);
            asked.push((name, one.to_string()));
        }
        let (action, set) = ("DescribeInstanceTypeOfferings", "instanceTypeOfferingSet");
        let read = |of: Part<'_>| {
            let text = |name| of.text(name)?.ok_or(Odd);
            Ok((text("instanceType")?, text("location")?))
        };
        self.every(action, set, asked, read).await
    }
}
